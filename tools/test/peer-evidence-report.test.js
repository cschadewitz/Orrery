// The five-agent evidence report (#1856, C6): rendered from a real run of the proof, and loud on a
// file that is not evidence.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { FakePeerService, runFiveAgents, writeFiveAgentEvidence } from "../../packages/testing/src/index.js";
import { renderPeerEvidence } from "../peer-evidence-report.js";

async function evidence(seeds) {
  const runs = [];
  for (const seed of seeds) {
    let now = Date.parse("2026-12-10T09:00:00.000Z");
    const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth: 8 } });
    runs.push(await runFiveAgents({ service, seed, advance: (ms) => (now += ms) }));
  }
  return { kind: "orrery.peer-five-agents.report-input", version: 1, note: "test size", runs };
}

describe("the peer evidence report", () => {
  it("renders the runs, the faults with their reasons, the end states and the invariants", async () => {
    const doc = await evidence([1, 1856]);
    const report = renderPeerEvidence(doc);
    expect(report).toContain("2 seeded runs, 2 passed every invariant.");
    expect(report).toContain("They make no latency promise.");
    expect(report).toMatch(/\| 1856 \| yes \| \d+ \| \d+ \| \d+ \|/);
    expect(report).toContain("| drop-tunnel | 0 of 2 | needs the delegation bridge (B6) |");
    expect(report).toContain("| steer |");
    expect(report).toMatch(/All \d+ invariants held/);
    expect(report).toContain("- a replayed send admits nothing new");
  });

  it("lists a broken invariant and exits non-zero from the command line", async () => {
    const doc = await evidence([3]);
    doc.runs[0].passed = false;
    doc.runs[0].invariants.push({ name: "a made-up rule", held: false, detail: "for the test" });
    expect(renderPeerEvidence(doc)).toContain("- seed 3: a made-up rule (for the test)");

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
      expect(status).toBe(1);
      expect(readFileSync(output, "utf8")).toContain("| 3 | **no** |");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a file that is not evidence", () => {
    expect(() => renderPeerEvidence({ kind: "something-else", version: 1, runs: [] })).toThrow(
      /not five-agent evidence/,
    );
  });
});
