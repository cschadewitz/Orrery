// The five-agent evidence report (#1856, C6): rendered from a real run of the proof, honest about
// its level and about skipped cases, and loud on a file that is not evidence.
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  FIVE_AGENT_FAULTS,
  FakePeerService,
  peerCheck,
  runFiveAgents,
  writeFiveAgentEvidence,
} from "../../packages/testing/src/index.js";
import { COMBINED_PARTS, REQUIRED_CASES, combinePeerEvidence, renderPeerEvidence } from "../peer-evidence-report.js";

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
    // A refused file writes no report.
    return { status, report: existsSync(output) ? readFileSync(output, "utf8") : undefined };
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

  it("never upgrades a run recorded as failed or incomplete, from the command line either", async () => {
    // Every case ran and every invariant held, but the run says it failed: refused, never exit 0.
    const failed = await evidence([2], true);
    failed.runs[0].status = "failed";
    expect(() => renderPeerEvidence(failed)).toThrow(/recorded as failed, but its results are passed/);
    const { status, report } = await command(failed);
    expect(status).not.toBe(0);
    expect(report).toBeUndefined();

    const incomplete = await evidence([2], true);
    incomplete.runs[0].status = "incomplete";
    expect(() => renderPeerEvidence(incomplete)).toThrow(/recorded as incomplete, but its results are passed/);
    // A case failed, yet the run says only incomplete: its results are worse, and still refused.
    const understated = await evidence([4]);
    understated.runs[0].faults.find((f) => f.result === "passed").result = "failed";
    expect(() => renderPeerEvidence(understated)).toThrow(/recorded as incomplete, but its results are failed/);
  });

  it("refuses a recorded missing list that disagrees with the case rows", async () => {
    const unlisted = await evidence([4]);
    unlisted.runs[0].missing = ["restart-daemon"];
    expect(() => renderPeerEvidence(unlisted)).toThrow(/recorded as missing \["restart-daemon"\]/);
    const extra = await evidence([2], true);
    extra.runs[0].missing = ["steer"];
    expect(() => renderPeerEvidence(extra)).toThrow(/case rows leave \[\] unrun/);
  });

  it("refuses a case recorded twice", async () => {
    const doc = await evidence([2], true);
    const run = doc.runs[0];
    // A second, failed row for a case would otherwise hide behind the first one's pass.
    run.faults.push({ ...run.faults.find((f) => f.fault === "steer"), result: "failed" });
    run.status = "failed";
    expect(() => renderPeerEvidence(doc)).toThrow(/a case recorded more than once: steer/);
    expect((await command(doc)).status).not.toBe(0);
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

  it("reports a native run with its route, and never as passed while a required case is skipped", async () => {
    // The shape `peers-native-1856.test.ts` writes: real agents, so no seed and its own case rows.
    const doc = await evidence([4], true);
    const run = doc.runs[0];
    run.level = "native";
    run.seed = 0;
    run.route = { driver: "claude-agent-sdk", agent: "Claude Code 2.1.340", model: "a scripted stand-in" };
    const tunnel = run.faults.find((f) => f.fault === "drop-tunnel");
    Object.assign(tunnel, { result: "skipped", applied: false, outcome: "no second daemon in this run" });
    run.status = "incomplete";
    run.missing = ["drop-tunnel"];
    const { status, report } = await command(doc);
    expect(report).toContain("**Level: native.** Native evidence: a real `orrery serve`");
    expect(report).toContain("not how a real model uses the tools");
    expect(report).toContain(
      "Route: Claude Code 2.1.340 on the `claude-agent-sdk` driver; the model was a scripted stand-in.",
    );
    expect(report).toContain("Overall: *incomplete*. 1 run: 0 passed, 1 incomplete, 0 failed.");
    expect(report).toContain("| drop-tunnel | 0 | 0 | 1 | no second daemon in this run |");
    expect(status).toBe(3);
  });

  it("refuses native evidence without its route, and a route on any other level", async () => {
    const doc = await evidence([5], true);
    doc.runs[0].level = "native";
    expect(() => renderPeerEvidence(doc)).toThrow(/native evidence without its route/);
    doc.runs[0].route = { driver: "claude-agent-sdk", agent: "", model: "a scripted stand-in" };
    expect(() => renderPeerEvidence(doc)).toThrow(/route has no agent/);
    doc.runs[0].level = "durable";
    doc.runs[0].route = { driver: "claude-agent-sdk", agent: "Claude Code", model: "a scripted stand-in" };
    expect(() => renderPeerEvidence(doc)).toThrow(/a route is recorded only for native evidence/);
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

describe("the combined peer evidence report (#2368)", () => {
  const check = (name, held = true) => {
    const c = peerCheck(name, "A check in a test.");
    c.holds("a rule | with a pipe", held, "what broke");
    return c.evidence({ participants: 8 }, { mailboxDepth: 64 });
  };
  /** The shape the live tests record, cut to what the report reads. */
  const live = (five = false) => ({
    issue: 1856,
    format: 1,
    ...(five
      ? { case: "peers-five", remoteMessages: [], steer: { to: "scribe", outcome: "steered" }, restart: {} }
      : {}),
    recordedAt: "2026-12-23T00:00:00.000Z",
    mode: "live",
    model: "claude-haiku",
    participants: [{ label: "asker", deliveryMode: "tools", state: "closed", closeReason: "step-completed" }],
    messages: [{ deliveries: [{ to: "answerer", state: "acknowledged" }] }],
    usage: { usdAtOpusRates: 0.069 },
    outcome: { runStatus: "succeeded", passed: true },
  });
  const level = async (name) => {
    const doc = await evidence([2], true);
    doc.runs[0].level = name;
    if (name === "native") doc.runs[0].route = { driver: "sdk", agent: "Claude Code", model: "a stand-in" };
    return doc;
  };
  const whole = async () => [
    await level("durable"),
    await level("native"),
    live(),
    live(true),
    check("load"),
    check("reconnect"),
  ];

  it("passes only with every kind of evidence, each in its own row", async () => {
    const { status, report } = combinePeerEvidence(await whole());
    expect(status).toBe("passed");
    for (const name of Object.keys(COMBINED_PARTS))
      expect(report).toMatch(new RegExp(`\\| ${name} \\| .* \\| passed \\|`));
    expect(report).toContain("### Required cases");
    expect(report).toContain("$0.069");
  });

  it("is incomplete while a kind is absent, and names it", async () => {
    const { status, report } = combinePeerEvidence((await whole()).slice(1));
    expect(status).toBe("incomplete");
    expect(report).toContain("Not given: durable.");
    expect(report).toMatch(/\| durable \| .* \| \*not given\* \|/);
  });

  it("fails on a broken invariant, an untaken delivery or a run that did not succeed", async () => {
    const broken = combinePeerEvidence([check("load", false)]);
    expect(broken.status).toBe("failed");
    expect(broken.report).toContain("(what broke)");
    const untaken = live();
    untaken.messages[0].deliveries[0].state = "pending";
    expect(combinePeerEvidence([untaken]).status).toBe("failed");
    const stopped = live(true);
    stopped.outcome.runStatus = "failed";
    expect(combinePeerEvidence([stopped]).status).toBe("failed");
  });

  it("refuses a stand-in recording as real-model evidence, two of one kind, and what is no evidence", () => {
    expect(() => combinePeerEvidence([{ ...live(), mode: "stand-in" }])).toThrow(/with no real model/);
    expect(() => combinePeerEvidence([check("load"), check("load", false)])).toThrow(/more than once: load/);
    expect(() => combinePeerEvidence([{ kind: "something-else" }])).toThrow(/unknown kind/);
    expect(() => combinePeerEvidence([{ ...check("load"), invariants: [] }])).toThrow(/no invariants/);
  });
});
