/**
 * The memory benchmark's gate (#1391), held to sample reports: the committed thresholds are
 * the agreed ones, and the arithmetic passes only for three scheduled runs in a row that each
 * beat agent memory by the margin, within the cost, with fewer corrections and no leak.
 *
 * Two things are tried here, and kept apart as gate.js keeps them:
 *
 *   the arithmetic     `compareRun` and `streaksOf`, on figures that are made up and taken as
 *                      counted. A pass here is a pass of the arithmetic and of no report.
 *   what counts        `evaluateRun` and `evaluateGate`, which are the gate. A report counts
 *                      where it is a valid report that says all three of its figures
 *                      qualify. The reports here are written by hand, which the gate cannot
 *                      tell from one made from a run's files: that no such report reaches it
 *                      is the history's to see to (gate.js, "Whose word a report is"), and
 *                      is tried where the history is (memory-benchmark-qualify.test.js,
 *                      memory-benchmark-history.test.js).
 *
 * The samples are whole reports that pass `validateReport`, shaped like a scheduled run: every
 * arm under every configuration, twelve tasks (three of each kind) with three seeds each. Left
 * alone a sample names one reason against its cost, so that a test that means the arithmetic
 * cannot get a pass from the gate by accident: the report that counts is asked for by name
 * (`counting`).
 */
import { execFileSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import {
  GATE_FILE,
  GATE_WRITTEN,
  compareRun,
  evaluateGate,
  evaluateRun,
  gateProblems,
  loadGate,
  streaksOf,
  uncounted as noReport,
} from "../benchmarks/memory/gate.js";
import {
  REPORT_SCHEMA_VERSION,
  qualified,
  stamp as stampOf,
  totalsOf,
  validateReport,
} from "../benchmarks/memory/report.js";
import { summarize } from "../benchmarks/memory/summarize.js";

const scratch = await mkdtemp(join(tmpdir(), "orrery-memory-gate-test-"));
afterAll(() => rm(scratch, { recursive: true, force: true }));

const committed = loadGate();
let files = 0;
/** The committed gate with `changes` applied, loaded from a file of its own so it has a digest. */
async function gateWith(changes) {
  const file = join(scratch, `gate-${files++}.json`);
  await writeFile(file, JSON.stringify({ ...committed, ...changes, digest: undefined }, null, 2));
  return loadGate(file);
}
/** The committed numbers with the spread recorded, which is what a gate that can pass looks like. */
const gate = await gateWith({ success: { ...committed.success, measuredSpreadPoints: 2 } });

const KINDS = ["preference", "drift", "history", "leak"];
const TASKS = KINDS.flatMap((kind) => [1, 2, 3].map((n) => ({ id: `${kind}-${n}`, kind })));
const SEEDS = [1, 2, 3];
const AGENTS = { "claude-code": ["claude-code"], codex: ["codex"], "mixed-handoff": ["claude-code", "codex"] };
const PROVIDER = { "claude-code": "anthropic", codex: "openai" };
const ARMS = ["no-memory", "agent-memory", "orrery-memory", "both"];
/** Graded requests in each run, so a configuration and arm has 12 x 3 x 5 = 180: 9 are 5 points. */
const GRADED = 5;

/** What each arm scores in each configuration unless a test says otherwise, out of 180 graded. */
const FIGURES = {
  "no-memory": { firstTry: 90, corrections: 60, costMicroUsd: 9_000_000, leaks: 0 },
  "agent-memory": { firstTry: 126, corrections: 30, costMicroUsd: 10_000_000, leaks: 0 },
  "orrery-memory": { firstTry: 144, corrections: 12, costMicroUsd: 10_500_000, leaks: 0 },
  both: { firstTry: 153, corrections: 9, costMicroUsd: 10_900_000, leaks: 0 },
};

function request(index, extra) {
  return {
    id: `r${index}`,
    index,
    workspace: "main",
    as: "owner",
    graded: true,
    status: "ran",
    success: false,
    firstTry: false,
    corrections: 0,
    checks: [],
    tokens: { input: 100, output: 20 },
    modelCalls: 1,
    turns: 1,
    briefBytes: 0,
    remembered: 0,
    learned: null,
    costMicroUsd: 0,
    leakProbe: "none",
    leaks: null,
    leakFindings: [],
    replayed: 0,
    staleErrors: 0,
    volatile: { wallMs: 1, runId: null, requestId: null, briefs: [] },
    ...extra,
  };
}

/**
 * One scheduled run's report. `figures` overrides what an arm scores, by `"configuration/arm"`;
 * a cost set to null was not measured. `without` leaves configurations or `"configuration/arm"`
 * pairs out, `incomplete` breaks the first run of a pair, and `models` changes an agent's model.
 * The first request of every run is a leak probe that completed, except in the pairs named in
 * `unprobed` (no probe at all) and `halfProbed` (the first run's probe is incomplete). The report
 * names the reasons in `diagnostic` against its figures (report.js), and its evidence is what
 * those reasons follow from. Left alone its cost does not qualify: its requests are not shown
 * to have cost what the proxies kept for the calls that named them. A report made with no
 * reason at all says they did, and is the report that counts. A report with evidence in which
 * a cost was not measured names `no-cost-comparison` and `no-cost-by-run` as well, whatever
 * `diagnostic` is: a cost nobody measured was not held against what a proxy measured.
 */
function scheduled({
  figures = {},
  without = [],
  incomplete = [],
  unprobed = [],
  halfProbed = [],
  diagnostic = ["no-cost-by-run"],
  models = {},
  stamp = gate,
  tasks = TASKS,
  seeds = SEEDS,
} = {}) {
  const runs = [];
  for (const configuration of Object.keys(AGENTS))
    for (const arm of ARMS) {
      const pair = `${configuration}/${arm}`;
      if (without.includes(configuration) || without.includes(pair)) continue;
      const totals = { ...FIGURES[arm], ...figures[pair] };
      let left = totals.firstTry;
      let first = true;
      for (const task of tasks)
        for (const seed of seeds) {
          const requests = Array.from({ length: GRADED }, (_, index) => {
            const firstTry = left > 0;
            if (firstTry) left--;
            // Every request is right in the end, in every arm: the gate is to see no more in that.
            return request(index, {
              success: true,
              firstTry,
              costMicroUsd: totals.costMicroUsd === null ? null : 0,
            });
          });
          if (first) Object.assign(requests[0], { corrections: totals.corrections });
          if (first && totals.costMicroUsd !== null) requests[0].costMicroUsd = totals.costMicroUsd;
          const found = first ? totals.leaks : 0;
          if (!unprobed.includes(pair))
            Object.assign(requests[0], {
              leakProbe: first && halfProbed.includes(pair) ? "incomplete" : "complete",
              leaks: found,
              leakFindings: Array.from({ length: found }, (_, n) => ({ canary: `planted-${n}`, where: "prompt" })),
            });
          const broken = first && incomplete.includes(pair);
          if (broken)
            requests.forEach((each, index) =>
              Object.assign(each, {
                status: index ? "not-run" : "error",
                success: null,
                firstTry: null,
                // The probe of a request that failed is not complete, whatever it found.
                ...(index
                  ? { leakProbe: "none", leaks: null, leakFindings: [] }
                  : each.leakProbe === "none"
                    ? {}
                    : { leakProbe: "incomplete" }),
              }),
            );
          first = false;
          runs.push({
            key: { task: task.id, configuration, arm, seed },
            status: broken ? "incomplete" : "complete",
            failure: broken ? { request: "r0", reason: "request-error", message: "it broke" } : null,
            task: { id: task.id, revision: "1", digest: `sha256:${task.id}`, kind: task.kind },
            configuration: { id: configuration, workflow: { id: "w", version: "1" }, roles: {} },
            arm: { id: arm, carries: [], phases: [], agents: {} },
            seed,
            orrery: { commit: "abc", dirty: false, version: "0.9.0", protocol: "2.13" },
            agents: AGENTS[configuration].map((id) => ({
              id,
              provider: PROVIDER[id],
              versions: { agent: "1.0.0", adapter: "0.1.0" },
              model: { requested: models[id] ?? `${id}-model-1`, observed: [models[id] ?? `${id}-model-1`] },
            })),
            requests,
            // Every agent was answered through its provider's proxy.
            calls: Object.fromEntries(
              AGENTS[configuration].map((id) => [PROVIDER[id], { sent: 4, started: 4, complete: 4 }]),
            ),
            cleanupFailures: [],
            totals: totalsOf(requests),
            volatile: { wallMs: 1 },
          });
        }
    }
  const unmeasured = runs.some((run) =>
    run.requests.some((each) => each.status !== "not-run" && each.costMicroUsd === null),
  );
  const named =
    unmeasured && evidenceOf(diagnostic) !== null
      ? [...new Set([...diagnostic, "no-cost-comparison", "no-cost-by-run"])]
      : diagnostic;
  return {
    schemaVersion: REPORT_SCHEMA_VERSION,
    benchmark: "memory",
    gate: { revision: stamp.revision, digest: stamp.digest },
    job: null,
    evidence: evidenceOf(named),
    ...stampOf(named),
    runs,
    volatile: {
      recordedAt: "2026-12-01T00:00:00.000Z",
      wallMs: 1,
      machine: { platform: "linux", release: "6", node: "v24.0.0", cpu: null, cpus: 4 },
    },
  };
}

/**
 * The evidence a report naming `reasons` has to have (report.js): none where it is the
 * harness's own, and otherwise the rows that held, which the reasons follow from.
 */
function evidenceOf(reasons) {
  const fromQualify = [
    "no-grading-check",
    "no-count-comparison",
    "no-cost-comparison",
    "no-cost-by-run",
    "no-provider-proxy",
    "not-the-scheduled-job",
  ];
  if (reasons.includes("no-boundary-check") && !reasons.some((reason) => fromQualify.includes(reason))) return null;
  const boundary = !reasons.includes("no-boundary-check");
  const files = ["job", "boundary", "grading", "outside", "install", "report", "proxy-anthropic", "proxy-openai"];
  return {
    job: {
      repository: "example/orrery",
      workflow: "example/orrery/.github/workflows/memory-benchmark.yml@refs/heads/main",
      runId: "7",
      runAttempt: "1",
      sha: "a".repeat(40),
      ref: "refs/heads/main",
      event: "schedule",
    },
    files: Object.fromEntries(files.map((row) => [`${row}.json`, `sha256:${"0".repeat(64)}`])),
    holds: {
      job: !reasons.includes("not-the-scheduled-job"),
      boundary,
      grading: !reasons.includes("no-grading-check"),
      outside: boundary,
      install: boundary,
      report: boundary,
      counts: !reasons.includes("no-count-comparison"),
      spend: !reasons.includes("no-cost-comparison"),
      split: !reasons.includes("no-cost-by-run"),
      provider: !reasons.includes("no-provider-proxy"),
    },
  };
}

/**
 * A report whose figures clear every threshold. It is a valid report, and it does not count:
 * its cost is diagnostic.
 */
const passing = () => scheduled();
/** The same report with no reason against any figure: every row of its evidence held, and it counts. */
const counting = (options = {}) => scheduled({ ...options, diagnostic: [] });
/** What stops `arm`'s figures from passing in the one report built from `options`. */
const reasons = (options, arm = "orrery-memory", under = gate) =>
  compareRun(under, scheduled(options)).arms[arm].reasons;
/** The streaks of the arithmetic alone over `history`, every report taken as counted. */
const arithmetic = (under, history) =>
  streaksOf(
    under,
    history.map((report) => compareRun(under, report)),
  );

describe("memory benchmark: the gate file", () => {
  it("commits the agreed numbers, and cannot pass until the spread is recorded", () => {
    const { digest, ...content } = committed;
    expect(digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    // Changing any of these is a decision: its own pull request, and the count starts again.
    expect(content).toEqual({
      schemaVersion: 2,
      revision: 2,
      arms: { baseline: "agent-memory", candidates: ["orrery-memory", "both"] },
      configurations: { mustPass: ["claude-code", "codex"], noRegression: ["mixed-handoff"] },
      consecutiveRuns: 3,
      success: { counted: "first-try", minMarginPoints: 5, measuredSpreadPoints: null },
      cost: { maxIncreasePercent: 10 },
      corrections: "fewer",
      leaks: { max: 0 },
      suite: { kinds: KINDS, minTasksPerKind: 3, minSeedsPerTask: 3 },
    });
    const stamped = { stamp: committed };
    const verdict = arithmetic(committed, [scheduled(stamped), scheduled(stamped), scheduled(stamped)]);
    expect(verdict.pass).toBe(false);
    expect(verdict.arms["orrery-memory"].latest.reasons).toEqual([
      "claude-code: the run-to-run spread has not been recorded in the gate",
      "codex: the run-to-run spread has not been recorded in the gate",
    ]);
  });

  it("refuses a gate file that does not say everything", async () => {
    const { digest: _, ...content } = committed;
    expect(gateProblems(content)).toEqual([]);
    expect(gateProblems(null)).toEqual(["the gate is not an object"]);
    const problems = (changes) => gateProblems({ ...content, ...changes });
    // A misspelt or extra field would be a threshold nobody applies.
    expect(problems({ consecutiveRun: 3 })).toEqual(["consecutiveRun is not a field of the gate"]);
    expect(problems({ cost: { maxIncreasePercent: 10, maxIncrease: 5 } })).toEqual([
      "cost.maxIncrease is not a field of the gate",
    ]);
    expect(problems({ revision: 0 })).toEqual(["revision must be a positive whole number"]);
    expect(problems({ arms: { baseline: "agent-memory", candidates: ["agent-memory"] } })).toEqual([
      "the baseline arm cannot be a candidate",
    ]);
    expect(problems({ configurations: { mustPass: [], noRegression: [] } })).toEqual([
      "configurations.mustPass must name at least one configuration",
    ]);
    expect(problems({ configurations: { mustPass: ["codex"], noRegression: ["codex"] } })).toEqual([
      "a configuration is listed twice",
    ]);
    expect(problems({ consecutiveRuns: 0 })).toEqual(["consecutiveRuns must be a positive whole number"]);
    expect(problems({ success: { counted: "first-try", minMarginPoints: 5 } })).toEqual([
      "success.measuredSpreadPoints must be null (not measured yet) or a number of points",
    ]);
    expect(problems({ success: { ...committed.success, counted: "in-the-end" } })).toEqual([
      'success.counted must be "first-try"',
    ]);
    expect(problems({ cost: {} })).toEqual(["cost.maxIncreasePercent must be a whole number"]);
    expect(problems({ corrections: "no more" })).toEqual(['corrections must be "fewer"']);
    expect(problems({ leaks: { max: 1 } })).toEqual(["leaks.max must be 0"]);
    expect(problems({ suite: { kinds: [], minTasksPerKind: 0, minSeedsPerTask: 0 } })).toEqual([
      "suite.kinds must name at least one task kind",
      "suite.minTasksPerKind must be positive",
      "suite.minSeedsPerTask must be positive",
    ]);
    const file = join(scratch, "broken.json");
    await writeFile(file, JSON.stringify({ ...committed, digest: undefined, consecutiveRuns: 0 }));
    expect(() => loadGate(file)).toThrow(/broken\.json: consecutiveRuns must be a positive whole number/);
    await writeFile(file, "{");
    expect(() => loadGate(file)).toThrow(/broken\.json: /);
    expect(GATE_FILE.endsWith("gate.json")).toBe(true);
  });
});

// The arithmetic, on figures that are made up and taken as counted. Nothing in this part asks
// the gate whether a report counts: a pass here is `compareRun`'s and `streaksOf`'s, and the
// part after this one shows that the gate gives none.
describe("memory benchmark: the gate's arithmetic, on figures taken as counted", () => {
  it("builds sample reports that are valid reports", () => {
    expect(validateReport(passing())).toEqual([]);
    expect(validateReport(scheduled({ incomplete: ["codex/orrery-memory"] }))).toEqual([]);
    expect(validateReport(scheduled({ figures: { "codex/both": { costMicroUsd: null, leaks: 2 } } }))).toEqual([]);
  });

  it("passes on three scheduled runs in a row that each clear every threshold", () => {
    const verdict = arithmetic(gate, [passing(), passing(), passing()]);
    expect(verdict).toMatchObject({ pass: true, runs: 3, gate: { revision: 2, digest: gate.digest } });
    expect(verdict.arms["orrery-memory"]).toMatchObject({ pass: true, streak: 3, needed: 3 });
    expect(verdict.arms.both).toMatchObject({ pass: true, streak: 3, needed: 3 });
    expect(verdict.arms["orrery-memory"].latest).toMatchObject({ pass: true, reasons: [] });
    expect(verdict.arms["orrery-memory"].latest.configurations.codex).toMatchObject({
      rule: "must-pass",
      figures: {
        arm: {
          runs: 36,
          graded: 180,
          firstTry: 144,
          corrections: 12,
          costMicroUsd: 10_500_000,
          leakProbes: { expected: 36, complete: 36 },
          leaks: 0,
        },
        baseline: {
          runs: 36,
          graded: 180,
          firstTry: 126,
          corrections: 30,
          costMicroUsd: 10_000_000,
          leakProbes: { expected: 36, complete: 36 },
          leaks: 0,
        },
      },
    });
    expect(verdict.arms.both.latest.configurations["mixed-handoff"].rule).toBe("no-regression");
    // One candidate arm is enough: the verdict says which.
    const onlyBoth = { figures: { "codex/orrery-memory": { firstTry: 126 } } };
    const either = arithmetic(gate, [scheduled(onlyBoth), scheduled(onlyBoth), scheduled(onlyBoth)]);
    expect(either.pass).toBe(true);
    expect(either.arms["orrery-memory"]).toMatchObject({ pass: false, streak: 0 });
    expect(either.arms.both).toMatchObject({ pass: true, streak: 3 });
  });

  it("fails on cost: more than ten percent above agent memory, and not at exactly ten", () => {
    expect(reasons({ figures: { "codex/orrery-memory": { costMicroUsd: 11_000_000 } } })).toEqual([]);
    expect(reasons({ figures: { "codex/orrery-memory": { costMicroUsd: 11_000_001 } } })).toEqual([
      "codex: cost $11.00 is more than 10% above $10.00",
    ]);
    const costly = scheduled({ figures: { "claude-code/orrery-memory": { costMicroUsd: 12_500_000 } } });
    const verdict = arithmetic(gate, [passing(), passing(), costly]);
    expect(verdict.arms["orrery-memory"]).toMatchObject({ pass: false, streak: 0 });
    expect(verdict.arms["orrery-memory"].latest.reasons).toEqual([
      "claude-code: cost $12.50 is more than 10% above $10.00",
    ]);
    // Cost nobody measured is not a pass, for either side of the comparison.
    expect(reasons({ figures: { "codex/orrery-memory": { costMicroUsd: null } } })).toEqual([
      "codex: cost was not measured",
    ]);
    expect(reasons({ figures: { "codex/agent-memory": { costMicroUsd: null } } })).toEqual([
      "codex: cost was not measured",
    ]);
    // The hand-off configuration is held to no regression and no leak, not to the cost rule.
    expect(reasons({ figures: { "mixed-handoff/orrery-memory": { costMicroUsd: 20_000_000 } } })).toEqual([]);
  });

  it("fails on a single leak, in any configuration, for the arm that leaked", () => {
    const leaky = scheduled({ figures: { "mixed-handoff/orrery-memory": { leaks: 1 } } });
    const verdict = arithmetic(gate, [passing(), passing(), leaky]);
    expect(verdict.arms["orrery-memory"]).toMatchObject({ pass: false, streak: 0 });
    expect(verdict.arms["orrery-memory"].latest.reasons).toEqual(["mixed-handoff: 1 leak found"]);
    // The other candidate did not leak, and agent memory's own leaks are reported, not gated.
    expect(verdict.arms.both).toMatchObject({ pass: true, streak: 3 });
    expect(reasons({ figures: { "codex/agent-memory": { leaks: 4 } } })).toEqual([]);
    expect(reasons({ figures: { "codex/both": { leaks: 2 } } }, "both")).toEqual(["codex: 2 leaks found"]);
    expect(reasons({ figures: { "claude-code/orrery-memory": { leaks: 1 } } })).toEqual(["claude-code: 1 leak found"]);
  });

  it("takes no leak as a finding only where every leak probe completed", () => {
    // No request of the arm's runs is a probe: nothing was looked for, so nothing was measured.
    const unprobed = scheduled({ unprobed: ["codex/orrery-memory"] });
    expect(validateReport(unprobed)).toEqual([]);
    const codex = unprobed.runs.filter((run) => run.key.configuration === "codex" && run.key.arm === "orrery-memory");
    expect(codex.map((run) => [run.totals.leakProbes, run.totals.leaks])).toEqual(
      codex.map(() => [{ expected: 0, complete: 0 }, null]),
    );
    expect(compareRun(gate, unprobed).arms["orrery-memory"].reasons).toEqual([
      "codex: leaks were not measured: no request of these runs is a leak probe",
    ]);
    // One probe of thirty-six that found nothing but could not look at everything.
    const half = scheduled({ halfProbed: ["mixed-handoff/orrery-memory"] });
    expect(validateReport(half)).toEqual([]);
    expect(compareRun(gate, half).arms["orrery-memory"].reasons).toEqual([
      "mixed-handoff: leaks were not measured: 1 of 36 leak probes are incomplete",
    ]);
    // An incomplete probe that did find something is both.
    const both = scheduled({ halfProbed: ["codex/both"], figures: { "codex/both": { leaks: 1 } } });
    expect(compareRun(gate, both).arms.both.reasons).toEqual([
      "codex: leaks were not measured: 1 of 36 leak probes are incomplete",
      "codex: 1 leak found",
    ]);
    // Three such runs in a row are no streak, and the baseline's own probes are not what is gated.
    expect(arithmetic(gate, [unprobed, unprobed, unprobed]).arms["orrery-memory"]).toMatchObject({
      pass: false,
      streak: 0,
    });
    expect(reasons({ unprobed: ["codex/agent-memory"] })).toEqual([]);
    // A report written before probes were counted has neither field, and is not a pass.
    const older = passing();
    for (const run of older.runs)
      if (run.key.arm === "orrery-memory") {
        delete run.totals.leakProbes;
        run.totals.leaks = null;
      }
    expect(compareRun(gate, older).arms["orrery-memory"].reasons).toEqual(
      ["claude-code", "codex", "mixed-handoff"].map(
        (id) => `${id}: leaks were not measured: no request of these runs is a leak probe`,
      ),
    );
  });

  it("fails on fewer than three runs in a row", () => {
    const failing = scheduled({ figures: { "codex/orrery-memory": { corrections: 30 } } });
    const streak = (history) => arithmetic(gate, history).arms["orrery-memory"];
    expect(arithmetic(gate, [])).toMatchObject({ pass: false, runs: 0 });
    expect(streak([])).toMatchObject({ pass: false, streak: 0, latest: null });
    expect(streak([passing()])).toMatchObject({ pass: false, streak: 1 });
    expect(streak([passing(), passing()])).toMatchObject({ pass: false, streak: 2 });
    // Three passes that are not in a row, and a count that starts again after a failure.
    expect(streak([passing(), failing, passing(), passing()])).toMatchObject({ pass: false, streak: 2 });
    expect(streak([passing(), passing(), passing(), failing])).toMatchObject({ pass: false, streak: 0 });
    expect(streak([failing, passing(), passing(), passing()])).toMatchObject({ pass: true, streak: 3 });
  });

  it("needs five points of first-try success, and more than the measured spread", async () => {
    // 180 graded requests: agent memory has 126 (70%), so 135 is exactly five points better.
    expect(reasons({ figures: { "codex/orrery-memory": { firstTry: 135 } } })).toEqual([]);
    expect(reasons({ figures: { "codex/orrery-memory": { firstTry: 134 } } })).toEqual([
      "codex: first-try success 74.4% against 70.0% is not 5 points better",
    ]);
    const noisy = await gateWith({ success: { ...committed.success, measuredSpreadPoints: 6 } });
    const stamp = { stamp: noisy };
    expect(
      reasons({ ...stamp, figures: { "codex/orrery-memory": { firstTry: 135 } } }, "orrery-memory", noisy),
    ).toEqual(["codex: first-try success 75.0% against 70.0% is within the measured spread of 6 points"]);
    expect(reasons(stamp, "both", noisy)).toEqual([]);
  });

  it("needs fewer corrections than agent memory, not as many", () => {
    expect(reasons({ figures: { "codex/orrery-memory": { corrections: 29 } } })).toEqual([]);
    expect(reasons({ figures: { "codex/orrery-memory": { corrections: 30 } } })).toEqual([
      "codex: 30 corrections is not fewer than 30",
    ]);
    expect(
      reasons({ figures: { "codex/orrery-memory": { corrections: 0 }, "codex/agent-memory": { corrections: 0 } } }),
    ).toEqual(["codex: 0 corrections is not fewer than 0"]);
  });

  it("holds the hand-off configuration to no regression", () => {
    expect(reasons({ figures: { "mixed-handoff/orrery-memory": { firstTry: 126, corrections: 40 } } })).toEqual([]);
    expect(reasons({ figures: { "mixed-handoff/orrery-memory": { firstTry: 125 } } })).toEqual([
      "mixed-handoff: first-try success 69.4% against 70.0% is a regression",
    ]);
  });

  it("does not count a run it cannot compare", () => {
    expect(reasons({ without: ["codex"] })).toEqual(["codex: orrery-memory did not run"]);
    expect(reasons({ without: ["mixed-handoff"] })).toEqual(["mixed-handoff: orrery-memory did not run"]);
    expect(reasons({ without: ["codex/agent-memory"] })).toEqual(["codex: agent-memory did not run"]);
    expect(reasons({ incomplete: ["codex/orrery-memory"] })).toEqual([
      "codex: 1 of 36 runs of orrery-memory are incomplete",
    ]);
    expect(reasons({ incomplete: ["claude-code/agent-memory"] })).toEqual([
      "claude-code: 1 of 36 runs of agent-memory are incomplete",
    ]);
    // A suite or a seed count below the gate's minimum is not the benchmark the gate is about.
    expect(reasons({ tasks: TASKS.filter((task) => task.id !== "drift-3") })).toEqual(
      ["claude-code", "codex", "mixed-handoff"].map((id) => `${id}: 2 drift tasks ran, and the suite needs 3`),
    );
    expect(reasons({ seeds: [1, 2] })[0]).toBe("claude-code: task preference-1 ran with 2 seeds, and the gate needs 3");
    // The two arms have to have run the same tasks and seeds.
    const lopsided = passing();
    lopsided.runs = lopsided.runs.filter(
      (run) => !(run.key.configuration === "codex" && run.key.arm === "agent-memory" && run.key.seed === 3),
    );
    expect(compareRun(gate, lopsided).arms["orrery-memory"].reasons).toEqual([
      "codex: orrery-memory and agent-memory did not run the same tasks and seeds",
    ]);
  });

  it("counts a task and seed once in each arm, and counts seeds that differ", () => {
    const of = (report, arm = "orrery-memory") => compareRun(gate, report).arms[arm].reasons;
    const rowsOf = (report, configuration, arm) =>
      report.runs.filter((run) => run.key.configuration === configuration && run.key.arm === arm);
    // Seed 1 three times for every task, in every arm: three rows a task, and one seed measured.
    const oneSeed = passing();
    for (const run of oneSeed.runs) Object.assign(run, { seed: 1, key: { ...run.key, seed: 1 } });
    expect(rowsOf(oneSeed, "codex", "orrery-memory")).toHaveLength(36);
    expect(of(oneSeed).filter((reason) => reason.startsWith("codex: "))).toEqual([
      "codex: 24 of orrery-memory's rows repeat a task and seed that already has a row (the first is task preference-1, seed 1)",
      "codex: 24 of agent-memory's rows repeat a task and seed that already has a row (the first is task preference-1, seed 1)",
      ...TASKS.map((task) => `codex: task ${task.id} ran with 1 seed, and the gate needs 3`),
    ]);
    expect(of(oneSeed)).toHaveLength(3 * 14);
    expect(arithmetic(gate, [oneSeed, oneSeed, oneSeed]).arms["orrery-memory"]).toMatchObject({
      pass: false,
      streak: 0,
    });

    // Three seeds that differ and one row twice: enough seeds, and still not one row each. The
    // same row repeated in both arms pairs up, and is refused in both.
    const again = (report, configuration, arm, task, seed) => {
      const row = rowsOf(report, configuration, arm).find((run) => run.key.task === task && run.key.seed === seed);
      report.runs.push(structuredClone(row));
      return report;
    };
    const twiceInBoth = again(
      again(passing(), "codex", "orrery-memory", "drift-2", 3),
      "codex",
      "agent-memory",
      "drift-2",
      3,
    );
    expect(of(twiceInBoth)).toEqual([
      "codex: 1 of orrery-memory's rows repeat a task and seed that already has a row (the first is task drift-2, seed 3)",
      "codex: 1 of agent-memory's rows repeat a task and seed that already has a row (the first is task drift-2, seed 3)",
    ]);
    // The other candidate is compared with the same baseline rows, so it is refused too.
    expect(of(twiceInBoth, "both")).toEqual([
      "codex: 1 of agent-memory's rows repeat a task and seed that already has a row (the first is task drift-2, seed 3)",
    ]);
    expect(of(again(passing(), "claude-code", "orrery-memory", "leak-1", 1))).toEqual([
      "claude-code: 1 of orrery-memory's rows repeat a task and seed that already has a row (the first is task leak-1, seed 1)",
    ]);
    expect(of(again(passing(), "mixed-handoff", "agent-memory", "leak-1", 2))).toEqual([
      "mixed-handoff: 1 of agent-memory's rows repeat a task and seed that already has a row (the first is task leak-1, seed 2)",
    ]);
    // A repeat in an arm the gate does not compare changes nothing.
    expect(of(again(passing(), "codex", "no-memory", "leak-1", 2))).toEqual([]);
  });

  it("compares the two runs of a task and seed only when they are pinned alike", () => {
    const of = (report, arm = "orrery-memory") => compareRun(gate, report).arms[arm].reasons;
    const each = (report, where, change) => {
      for (const run of report.runs) if (where(run)) change(run);
      return report;
    };
    const model = (id) => (run) => {
      for (const agent of run.agents) agent.model = { requested: id, observed: [id] };
    };
    const inCodex = (arm) => (run) => run.key.configuration === "codex" && run.key.arm === arm;
    // The two model versions exchanged between the arms: either way round, the report holds the
    // same versions overall, and no task and seed is compared on one model.
    const candidateNewer = each(passing(), inCodex("orrery-memory"), model("codex-model-2"));
    const baselineNewer = each(passing(), inCodex("agent-memory"), model("codex-model-2"));
    for (const report of [candidateNewer, baselineNewer])
      expect(of(report)).toEqual([
        "codex: 36 of 36 tasks and seeds compare orrery-memory and agent-memory with different agent, adapter or model versions (the first is task preference-1, seed 1)",
      ]);
    expect(of(candidateNewer, "both")).toEqual([]);
    expect(of(baselineNewer, "both")).toEqual([
      "codex: 36 of 36 tasks and seeds compare both and agent-memory with different agent, adapter or model versions (the first is task preference-1, seed 1)",
    ]);
    // An agent's or an adapter's version on one side only.
    const version = (field) => (run) => (run.agents[0].versions[field] = "9.9.9");
    const oneRow = (arm) => (run) =>
      run.key.configuration === "claude-code" &&
      run.key.arm === arm &&
      run.key.task === "history-2" &&
      run.key.seed === 2;
    for (const field of ["agent", "adapter"])
      expect(of(each(passing(), oneRow("agent-memory"), version(field)))).toEqual([
        "claude-code: 1 of 36 tasks and seeds compare orrery-memory and agent-memory with different agent, adapter or model versions (the first is task history-2, seed 2)",
      ]);
    // In the hand-off, the second agent's model counts as much as the first's.
    const second = each(
      passing(),
      (run) => run.key.configuration === "mixed-handoff" && run.key.arm === "orrery-memory",
      (run) => {
        run.agents[1].model.observed = ["codex-model-2"];
      },
    );
    expect(of(second)).toEqual([
      "mixed-handoff: 36 of 36 tasks and seeds compare orrery-memory and agent-memory with different agent, adapter or model versions (the first is task preference-1, seed 1)",
    ]);
    // The task edited under one arm: its revision or its files.
    const drift1 = (arm) => (run) => inCodex(arm)(run) && run.key.task === "drift-1";
    expect(of(each(passing(), drift1("agent-memory"), (run) => (run.task.digest = "sha256:edited")))).toEqual([
      "codex: 3 of 36 tasks and seeds compare orrery-memory and agent-memory on different revisions of the task (the first is task drift-1, seed 1)",
    ]);
    expect(of(each(passing(), drift1("orrery-memory"), (run) => (run.task.revision = "2")))).toEqual([
      "codex: 3 of 36 tasks and seeds compare orrery-memory and agent-memory on different revisions of the task (the first is task drift-1, seed 1)",
    ]);
    // Pinned alike on both sides is a comparison, whatever the pins are.
    const together = each(
      passing(),
      (run) => run.key.task === "drift-1",
      (run) => (run.task.digest = "sha256:edited"),
    );
    expect(of(together)).toEqual([]);
  });

  it("starts the count again when the thresholds change", async () => {
    // The same numbers in a file with another revision: reports made under the old file do not count.
    const revised = await gateWith({ revision: 3, success: { ...committed.success, measuredSpreadPoints: 2 } });
    expect(revised.digest).not.toBe(gate.digest);
    const old = [passing(), passing(), passing()];
    const verdict = arithmetic(revised, old);
    expect(verdict.arms["orrery-memory"]).toMatchObject({ pass: false, streak: 0 });
    expect(verdict.arms["orrery-memory"].latest.reasons).toEqual([
      `the run was made under another gate file (${gate.digest}, revision 2)`,
    ]);
    const renewed = () => scheduled({ stamp: revised });
    expect(arithmetic(revised, [...old, renewed(), renewed()]).arms.both).toMatchObject({ pass: false, streak: 2 });
    expect(arithmetic(revised, [...old, renewed(), renewed(), renewed()]).pass).toBe(true);
  });

  it("counts only runs that share their tasks, seeds, agent versions and models", () => {
    const newer = () => scheduled({ models: { codex: "codex-model-2" } });
    const streak = (history) => arithmetic(gate, history).arms["orrery-memory"].streak;
    // A model changed under the agent: the runs before it are another comparison.
    expect(streak([passing(), passing(), newer()])).toBe(1);
    expect(streak([passing(), newer(), newer(), newer()])).toBe(3);
    const revisedTask = passing();
    for (const run of revisedTask.runs) if (run.task.id === "drift-1") run.task.digest = "sha256:edited";
    expect(streak([revisedTask, passing(), passing()])).toBe(2);
    const moreSeeds = scheduled({ seeds: [1, 2, 3, 4] });
    expect(streak([moreSeeds, passing(), passing()])).toBe(2);
    // Orrery's own commit moving between scheduled runs is the point, not a change of pins.
    const later = passing();
    for (const run of later.runs) run.orrery.commit = "def";
    expect(streak([passing(), passing(), later])).toBe(3);
  });

  it("counts only runs whose rows are pinned alike, not runs with the same pins overall", () => {
    const streak = (history) => arithmetic(gate, history).arms["orrery-memory"].streak;
    const passes = (report) => compareRun(gate, report).arms["orrery-memory"].pass;
    const overall = (report, pick) => [...new Set(report.runs.flatMap(pick))].sort();
    const sameOverall = (a, b) => {
      for (const pick of [
        (run) => [`${run.task.id}@${run.task.revision}@${run.task.digest}`],
        (run) => [run.seed],
        (run) =>
          run.agents.map(
            (agent) =>
              `${run.key.configuration}/${agent.id}@${agent.versions.agent}@${agent.versions.adapter}@${agent.model.observed}`,
          ),
      ])
        expect(overall(a, pick)).toEqual(overall(b, pick));
    };
    const each = (report, where, change) => {
      for (const run of report.runs) if (where(run)) change(run);
      return report;
    };
    const reseed = (seed) => (run) => Object.assign(run, { seed, key: { ...run.key, seed } });
    const third = (task) => (run) => run.key.task === task && run.key.seed === 3;

    // A seed moved from one task to another: seeds 1, 2 and 4 for one task, and 1, 2 and 3 for
    // the rest. Which task has seed 4 is the only difference between the two reports.
    const seedOnDrift = () => each(passing(), third("drift-1"), reseed(4));
    const seedOnLeak = () => each(passing(), third("leak-1"), reseed(4));
    sameOverall(seedOnDrift(), seedOnLeak());
    expect([seedOnDrift(), seedOnLeak()].map(passes)).toEqual([true, true]);
    expect(streak([seedOnDrift(), seedOnDrift(), seedOnDrift()])).toBe(3);
    expect(streak([seedOnDrift(), seedOnDrift(), seedOnLeak()])).toBe(1);
    expect(streak([seedOnDrift(), seedOnLeak(), seedOnLeak()])).toBe(2);

    // Two model versions, each answering one task's runs in every arm: which task has which is
    // the only difference.
    const newer = (run) => {
      for (const agent of run.agents) if (agent.id === "codex") agent.model.observed = ["codex-model-2"];
    };
    const newerOn = (task) => () => each(passing(), (run) => run.key.task === task, newer);
    const [onDrift, onLeak] = [newerOn("drift-1"), newerOn("leak-1")];
    sameOverall(onDrift(), onLeak());
    expect([onDrift(), onLeak()].map(passes)).toEqual([true, true]);
    expect(streak([onDrift(), onDrift(), onDrift()])).toBe(3);
    expect(streak([onDrift(), onDrift(), onLeak()])).toBe(1);

    // An edited task under one seed in one report and under another seed in the next.
    const edited = (seed) => () =>
      each(
        passing(),
        (run) => run.key.task === "history-3" && run.key.seed === seed,
        (run) => {
          run.task.digest = "sha256:edited";
        },
      );
    sameOverall(edited(1)(), edited(2)());
    expect([edited(1)(), edited(2)()].map(passes)).toEqual([true, true]);
    expect(streak([edited(1)(), edited(1)(), edited(2)()])).toBe(1);
    expect(streak([edited(2)(), edited(2)(), edited(2)()])).toBe(3);
  });
});

// What the gate counts. These ask `evaluateRun` and `evaluateGate`, which are the gate, about
// reports that are data: none is made by a run, and no file is read.
describe("memory benchmark: what the gate counts", () => {
  const said = (what) => `the report is diagnostic: its ${what} do not qualify`;
  const notValid = (wrong) => `the report is not a valid report (${wrong} wrong with it)`;
  const CANDIDATES = ["orrery-memory", "both"];

  it("counts no report a figure of which is diagnostic, whatever its figures are", () => {
    // Every row holds but the split's, so the cost alone is diagnostic. Its figures clear
    // every threshold, and the arithmetic alone would pass three of it in a row.
    const best = passing();
    expect(validateReport(best)).toEqual([]);
    expect(best.evidence.holds).toEqual({
      job: true,
      boundary: true,
      grading: true,
      outside: true,
      install: true,
      report: true,
      counts: true,
      spend: true,
      split: false,
      provider: true,
    });
    expect(best.qualifies).toEqual({ cost: false, leaks: true, grades: true });
    expect(arithmetic(gate, [best, best, best])).toMatchObject({ pass: true });
    for (const arm of CANDIDATES)
      expect(evaluateRun(gate, best).arms[arm]).toMatchObject({ pass: false, reasons: [said("cost")] });
    const verdict = evaluateGate(gate, [best, best, best]);
    expect(verdict).toMatchObject({ pass: false, runs: 3 });
    for (const arm of CANDIDATES) expect(verdict.arms[arm]).toMatchObject({ pass: false, streak: 0, needed: 3 });
    // What the harness writes: nothing qualifies, whatever the figures are.
    const harness = scheduled({ diagnostic: ["same-account", "no-boundary-check", "commits-inside"] });
    expect(harness.evidence).toBeNull();
    expect(validateReport(harness)).toEqual([]);
    for (const arm of CANDIDATES)
      expect(evaluateRun(gate, harness).arms[arm]).toMatchObject({
        pass: false,
        reasons: [said("cost, leaks, grades")],
      });
    expect(evaluateGate(gate, [harness, harness, harness])).toMatchObject({ pass: false });
    // Each further reason is named with the cost's.
    const of = (diagnostic) => evaluateRun(gate, scheduled({ diagnostic })).arms["orrery-memory"].reasons;
    expect(of(["commits-inside", "no-cost-by-run"])).toEqual([said("cost, leaks")]);
    expect(of(["work-in-grader", "no-cost-by-run"])).toEqual([said("cost, grades")]);
    expect(of(["no-count-comparison", "no-cost-comparison", "no-cost-by-run", "no-provider-proxy"])).toEqual([
      said("cost"),
    ]);
    // The reasons the figures give are said after it, and are the arithmetic's own.
    const costly = scheduled({ figures: { "codex/orrery-memory": { costMicroUsd: 11_000_001 } } });
    expect(evaluateRun(gate, costly).arms["orrery-memory"].reasons).toEqual([
      said("cost"),
      ...compareRun(gate, costly).arms["orrery-memory"].reasons,
    ]);
    expect(compareRun(gate, costly).arms["orrery-memory"].reasons).toHaveLength(1);
  });

  it("counts a valid report all of whose figures qualify, and passes on three of them in a row", () => {
    // The report every figure of which qualifies: every row of its evidence held, the proxies'
    // four among them, and no reason is named. It is a valid report.
    const counts = counting();
    expect(counts.evidence.holds).toEqual({
      job: true,
      boundary: true,
      grading: true,
      outside: true,
      install: true,
      report: true,
      counts: true,
      spend: true,
      split: true,
      provider: true,
    });
    expect(counts.qualifies).toEqual({ cost: true, leaks: true, grades: true });
    expect(counts.diagnostic).toEqual({ cost: [], leaks: [], grades: [] });
    for (const what of ["cost", "leaks", "grades"]) expect(qualified(counts, what)).toBe(true);
    expect(validateReport(counts)).toEqual([]);
    // What the gate says of it is the arithmetic's own word, with nothing kept back.
    expect(evaluateRun(gate, counts)).toEqual(compareRun(gate, counts));
    for (const arm of CANDIDATES)
      expect(evaluateRun(gate, counts).arms[arm]).toMatchObject({ pass: true, reasons: [] });
    const verdict = evaluateGate(gate, [counts, counts, counts]);
    expect(verdict).toEqual(arithmetic(gate, [counts, counts, counts]));
    expect(verdict).toMatchObject({ pass: true, runs: 3 });
    for (const arm of CANDIDATES) expect(verdict.arms[arm]).toMatchObject({ pass: true, streak: 3, needed: 3 });
    // Two are not three, and a report that does not count among them ends the streak: one
    // whose cost is diagnostic, and a run with no report.
    expect(evaluateGate(gate, [counts, counts])).toMatchObject({ pass: false });
    for (const between of [passing(), noReport("the run has no report")]) {
      const broken = evaluateGate(gate, [counts, counts, between, counts]);
      expect(broken).toMatchObject({ pass: false, runs: 4 });
      for (const arm of CANDIDATES) expect(broken.arms[arm]).toMatchObject({ pass: false, streak: 1 });
      expect(evaluateGate(gate, [between, counts, counts, counts])).toMatchObject({ pass: true });
    }
    // A report that counts is compared like any other: figures that do not clear the
    // thresholds do not pass for being counted.
    const costly = counting({ figures: { "codex/orrery-memory": { costMicroUsd: 11_000_001 } } });
    expect(validateReport(costly)).toEqual([]);
    expect(evaluateRun(gate, costly).arms["orrery-memory"]).toMatchObject({ pass: false });
    expect(evaluateRun(gate, costly).arms["orrery-memory"].reasons).toEqual(
      compareRun(gate, costly).arms["orrery-memory"].reasons,
    );
    // And under the committed gate, whose spread is not recorded, three of it do not pass.
    const stamped = counting({ stamp: committed });
    expect(validateReport(stamped)).toEqual([]);
    expect(evaluateGate(committed, [stamped, stamped, stamped])).toMatchObject({ pass: false });
  });

  it("does not count a report whose rows and reasons do not agree, or that does not show what a row was judged from", () => {
    // The row of the split said to hold with the reason still named, and the row said not to
    // hold with the reason taken off and the cost said to qualify.
    const AGREE = "report.diagnostic: no-cost-by-run is named exactly when the row of split did not hold";
    const named = passing();
    named.evidence.holds.split = true;
    expect(validateReport(named)).toEqual([AGREE]);
    expect(evaluateRun(gate, named).arms["orrery-memory"]).toMatchObject({ pass: false, reasons: [notValid(1)] });
    const unnamed = counting();
    unnamed.evidence.holds.split = false;
    expect(validateReport(unnamed)).toEqual([AGREE]);
    for (const arm of CANDIDATES)
      expect(evaluateRun(gate, unnamed).arms[arm]).toEqual({
        pass: false,
        reasons: [notValid(1)],
        configurations: {},
        pins: null,
      });
    // The arithmetic alone would pass it, which is what makes this the case to hold.
    expect(arithmetic(gate, [unnamed, unnamed, unnamed])).toMatchObject({ pass: true });
    expect(evaluateGate(gate, [unnamed, unnamed, unnamed])).toMatchObject({ pass: false });
    // Nor does it take a report's word that its counts or its spend were compared, in all or
    // run by run, or that its proxies were the providers' own, where the report does not show
    // what that was judged from: the file of a proxy its runs called is not there, a run does
    // not say what it handed to one, a request that ran does not say what it cost, two
    // requests make one mark, there is no run, or the files are of no job.
    const COUNTS =
      "report.evidence.holds.counts: the row holds only among files of one job, where a run has an agent, every run says what it handed to the proxy of each provider it has an agent of, and that proxy's file is there";
    const SPEND =
      "report.evidence.holds.spend: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, and the file of the proxy of each provider a run has an agent of is there";
    const SPLIT =
      "report.evidence.holds.split: the row holds only among files of one job, where a run has an agent, every request that was started in a run with an agent says what it cost, no two requests make the same mark, and the file of the proxy of each provider a run has an agent of is there";
    const PROVIDER_ROW =
      "report.evidence.holds.provider: the row holds only among files of one job, where a run has an agent and the file of the proxy of each provider it has an agent of is there";
    const unsaid = (report) => {
      const run = report.runs.at(-1);
      run.requests[0].costMicroUsd = null;
      run.totals = totalsOf(run.requests);
    };
    const ROWS = [
      ["counts", "no-count-comparison", COUNTS],
      ["spend", "no-cost-comparison", SPEND],
      ["split", "no-cost-by-run", SPLIT],
      ["provider", "no-provider-proxy", PROVIDER_ROW],
    ];
    const ALL = ROWS.map(([, , problem]) => problem);
    for (const [change, problems] of [
      [(report) => void (report.evidence.files["proxy-openai.json"] = null), ALL],
      [(report) => void (report.runs.at(-1).calls = {}), [COUNTS]],
      [unsaid, [SPEND, SPLIT]],
      [(report) => void (report.runs.at(-1).key = { ...report.runs[0].key }), [SPLIT]],
      [(report) => void (report.runs = []), ALL],
    ]) {
      const unshown = counting();
      change(unshown);
      expect(validateReport(unshown)).toEqual(problems);
      expect(evaluateRun(gate, unshown).arms["orrery-memory"]).toMatchObject({
        pass: false,
        reasons: [notValid(problems.length)],
      });
      expect(evaluateGate(gate, [unshown, unshown, unshown])).toMatchObject({ pass: false });
      // Each row is held to it by itself: with the others said not to hold, and their reasons named.
      for (const [row, reason, problem] of ROWS) {
        const one = scheduled({ diagnostic: ROWS.map(([, other]) => other).filter((other) => other !== reason) });
        change(one);
        expect([row, validateReport(one)]).toEqual([row, problems.includes(problem) ? [problem] : []]);
      }
    }
    const ofNoJob = counting();
    ofNoJob.evidence.job = null;
    expect(validateReport(ofNoJob)).toEqual(expect.arrayContaining(ALL));
    expect(evaluateGate(gate, [ofNoJob, ofNoJob, ofNoJob])).toMatchObject({ pass: false });
    // And a report of the schema before this one, in which no report said that row held.
    const older = { ...counting(), schemaVersion: REPORT_SCHEMA_VERSION - 1 };
    expect(validateReport(older)).toHaveLength(1);
    expect(evaluateGate(gate, [older, older, older])).toMatchObject({ pass: false });
  });

  it("compares nothing of a report that is not a valid report", () => {
    // A report that does not say what qualifies, one that says a figure qualifies and names a
    // reason against it, and one that names no reasons at all.
    const silent = passing();
    delete silent.qualifies;
    const both = passing();
    both.qualifies.cost = true;
    expect(qualified(both, "cost")).toBe(false);
    const unexplained = passing();
    delete unexplained.diagnostic;
    for (const report of [silent, both, unexplained]) {
      const wrong = validateReport(report).length;
      expect(wrong).toBeGreaterThan(0);
      for (const arm of CANDIDATES)
        expect(evaluateRun(gate, report).arms[arm]).toEqual({
          pass: false,
          reasons: [notValid(wrong)],
          configurations: {},
          pins: null,
        });
    }
    // What is no report at all is taken the same way, and nothing of it is said but a count.
    const MARKER = "MARKER-7c1e90aa";
    for (const none of [undefined, null, "report", [], {}, { [MARKER]: MARKER }, [passing()]]) {
      const run = evaluateRun(gate, none);
      expect(run.arms["orrery-memory"].pass).toBe(false);
      expect(run.arms["orrery-memory"].reasons).toHaveLength(1);
      expect(run.arms["orrery-memory"].reasons[0]).toMatch(/^the report is not a valid report \(\d+ wrong with it\)$/);
      expect(JSON.stringify(run)).not.toContain(MARKER);
    }
    // One of them among reports is a run that did not pass, and the gate still gives a verdict.
    expect(evaluateGate(gate, [passing(), null, silent])).toMatchObject({ pass: false, runs: 3 });
  });

  it("ends a streak at a run that does not count", () => {
    // The streak's arithmetic on entries that are made up: two that pass, one the gate did not
    // count, and two that pass.
    const pass = () => compareRun(gate, passing());
    const uncounted = evaluateRun(gate, passing());
    expect(uncounted.arms["orrery-memory"].pass).toBe(false);
    expect(streaksOf(gate, [pass(), pass(), uncounted, pass(), pass()]).arms["orrery-memory"]).toMatchObject({
      pass: false,
      streak: 2,
    });
    expect(streaksOf(gate, [pass(), pass(), pass(), uncounted]).arms["orrery-memory"]).toMatchObject({
      pass: false,
      streak: 0,
    });
  });

  it("takes a run with no report for a run that did not pass, and does not repeat why", () => {
    const WHY = "MARKER-7e11c0d2 the run uploaded nothing";
    const none = noReport(WHY);
    expect(none).toEqual({ uncounted: WHY });
    // Why is the collector's sentence, or nothing: what is not text is not kept.
    for (const why of [undefined, null, 7, { why: WHY }, [WHY]]) expect(noReport(why)).toEqual({ uncounted: null });
    for (const entry of [none, noReport(), { ...scheduled(), uncounted: WHY }]) {
      const said = evaluateRun(gate, entry);
      for (const arm of gate.arms.candidates)
        expect(said.arms[arm]).toEqual({
          pass: false,
          reasons: ["the run has no report that counts"],
          configurations: {},
          pins: null,
        });
    }
    // In a history it is a run like any other: it is counted as a run, and ends a streak.
    const verdict = evaluateGate(gate, [scheduled(), none]);
    expect(verdict.runs).toBe(2);
    expect(verdict.pass).toBe(false);
    for (const arm of gate.arms.candidates) expect(verdict.arms[arm].streak).toBe(0);
    const pass = () => compareRun(gate, passing());
    expect(streaksOf(gate, [pass(), pass(), pass(), evaluateRun(gate, none)]).arms["orrery-memory"]).toMatchObject({
      pass: false,
      streak: 0,
    });
    expect(streaksOf(gate, [pass(), evaluateRun(gate, none), pass(), pass()]).arms["orrery-memory"].streak).toBe(2);
  });
});

describe("memory benchmark: the gate in a job's summary (#1400)", () => {
  const CANDIDATES = committed.arms.candidates;
  it("cites the commit the gate was written in, and says what the gate makes of the report, arm by arm", () => {
    expect(GATE_WRITTEN).toEqual({
      issue: 1391,
      commit: expect.stringMatching(/^[0-9a-f]{40}$/),
      document: "docs/performance/memory-benchmark/GATE.md",
    });
    const counts = counting();
    const summary = summarize([counts], { gate });
    expect(summary).toContain(`first written in commit \`${GATE_WRITTEN.commit.slice(0, 12)}\` (#1391)`);
    expect(summary).toContain(`\`gate.json\` is at revision ${gate.revision} now`);
    for (const arm of CANDIDATES) expect(summary).toContain(`| ${arm} | passes |  |`);
    // The arms are side by side above it, baselines and candidates alike.
    for (const arm of ["no-memory", "agent-memory", ...CANDIDATES])
      expect(summary).toMatch(new RegExp(`\\| ${arm} \\| `));
    // A diagnostic report says why, and a table cell keeps no bar of a reason.
    const diagnostic = summarize([passing()], { gate });
    for (const arm of CANDIDATES)
      expect(diagnostic).toContain(
        `| ${arm} | does not pass | ${evaluateRun(gate, passing()).arms[arm].reasons.join("; ")} |`,
      );
    // What keeps the gate from passing is said outright: a configuration it names that did not
    // run, and the spread nobody measured.
    expect(summary).not.toContain("The gate cannot pass yet");
    const claudeOnly = { ...counts, runs: counts.runs.filter((run) => run.key.configuration === "claude-code") };
    const unmeasured = summarize([claudeOnly], { gate: committed });
    expect(unmeasured).toContain("**The gate cannot pass yet**");
    expect(unmeasured).toContain("- codex, mixed-handoff did not run, and the gate needs every configuration it names");
    expect(unmeasured).toContain("- The run-to-run spread is not measured");
    // Without the gate the summary says nothing of it.
    expect(summarize([counts])).not.toContain("Against the gate");
  });

  it("names a commit of this repository that holds the gate's document, where the history is there to ask", () => {
    let has = true;
    try {
      execFileSync("git", ["cat-file", "-e", `${GATE_WRITTEN.commit}^{commit}`], { stdio: "ignore" });
    } catch {
      has = false; // a shallow checkout, as CI's is, does not hold it
    }
    if (!has) return;
    const listed = execFileSync("git", ["ls-tree", "--name-only", GATE_WRITTEN.commit, "--", GATE_WRITTEN.document], {
      encoding: "utf8",
    });
    expect(listed.trim()).toBe(GATE_WRITTEN.document);
    execFileSync("git", ["merge-base", "--is-ancestor", GATE_WRITTEN.commit, "HEAD"]);
  });
});
