// The eval report (#2469): counts, intervals checked against known answers, and verdicts that do not overclaim.
import { describe, expect, it } from "vitest";
import {
  chanceOfNoDifference,
  describeEvalComparison,
  evalReport,
  parseEvalSuite,
  passRateDifference,
  passRateDifferenceInterval,
  passRateInterval,
  planEvalTrials,
  type CasePair,
  type EvalTrialPlan,
  type EvalTrialState,
  type ExperimentState,
} from "../src/index.js";

type Result = Partial<EvalTrialState> | "pass" | "fail" | "ungraded" | "waiting";
const DIGEST = `sha256:${"0".repeat(64)}`;

function experiment(
  shape: { cases: number; variants?: string[]; repeats: number },
  result: (plan: EvalTrialPlan) => Result,
  outcome: NonNullable<ExperimentState["ended"]>["outcome"] | "running" = "completed",
): ExperimentState {
  const suite = parseEvalSuite(
    JSON.stringify({
      id: "s",
      target: { workflow: "w" },
      cases: Array.from({ length: shape.cases }, (_, i) => ({ id: `c${i}` })),
      variants: (shape.variants ?? ["base", "new"]).map((id) => ({ id })),
      repeats: shape.repeats,
      graders: [{ id: "g", type: "outcome" }],
    }),
  );
  const trials = planEvalTrials(suite).map((plan): EvalTrialState => {
    const r = result(plan);
    const idle = { plan, attempt: 0, round: 0, grades: [] };
    if (r === "waiting") return idle;
    const started = { ...idle, attempt: 1 };
    const ran = { ...started, status: "finished" as const, outcome: "success" as const };
    if (typeof r !== "string") return r.status === undefined ? { ...ran, ...r } : { ...started, ...r };
    return { ...ran, round: 1, grades: [{ graderId: "g", verdict: r, reason: "r" }] };
  });
  return {
    experimentId: "exp_01ARZ3NDEKTSV4RRFFQ69G5FAV",
    createdAt: "2026-12-25T00:00:00Z",
    suite,
    pins: { suiteRevision: DIGEST, workflows: {} },
    trials,
    spent: [],
    seq: 0,
    ...(outcome === "running" ? {} : { ended: { at: "2026-12-25T01:00:00Z", outcome } }),
  };
}
const only = (e: ExperimentState) => evalReport(e).comparisons[0]!;
const table = (passes: number, trials: number, basePasses: number, baseTrials: number): CasePair => ({
  passes,
  trials,
  basePasses,
  baseTrials,
});

describe("the arithmetic", () => {
  it("gives Wilson's interval for a rate (Newcombe 1998, table I)", () => {
    for (const [k, n, low, high] of [
      [81, 263, 0.2553, 0.3662],
      [15, 148, 0.0624, 0.1605],
      [0, 20, 0, 0.1611],
      [1, 29, 0.0061, 0.1718],
    ] as const) {
      expect(passRateInterval(k, n).low).toBeCloseTo(low, 4);
      expect(passRateInterval(k, n).high).toBeCloseTo(high, 4);
    }
    expect(passRateInterval(0, 0)).toEqual({ low: 0, high: 1 });
    expect(passRateInterval(7, 7).high).toBe(1);
  });

  it("gives Miettinen and Nurminen's interval for a difference (56/70 against 48/80)", () => {
    const cases = [table(56, 70, 48, 80)];
    expect(passRateDifference(cases)).toBeCloseTo(0.2, 10);
    expect(passRateDifferenceInterval(cases).low).toBeCloseTo(0.0528, 4);
    expect(passRateDifferenceInterval(cases).high).toBeCloseTo(0.3382, 4);
  });

  it("gives the exact chance that nothing differs", () => {
    // One table is Fisher's test: 3 of 3 against 0 of 3 is one of 20 ways, on each side.
    expect(chanceOfNoDifference([table(3, 3, 0, 3)])).toBeCloseTo(2 / 20, 10);
    expect(chanceOfNoDifference([table(5, 5, 0, 5)])).toBeCloseTo(2 / 252, 10);
    // One trial each is the sign test: six cases all one way.
    expect(chanceOfNoDifference(Array.from({ length: 6 }, () => table(1, 1, 0, 1)))).toBeCloseTo(2 / 64, 10);
    expect(chanceOfNoDifference([table(4, 4, 4, 4)])).toBe(1);
    expect(chanceOfNoDifference([])).toBe(1);
  });

  it("mirrors when the two are swapped", () => {
    const there = passRateDifferenceInterval([table(5, 6, 1, 5), table(2, 4, 1, 6)]);
    const back = passRateDifferenceInterval([table(1, 5, 5, 6), table(1, 6, 2, 4)]);
    expect(back.low).toBeCloseTo(-there.high, 6);
    expect(back.high).toBeCloseTo(-there.low, 6);
  });
});

/** A small seeded generator (mulberry32), so a simulation gives one answer. */
function seeded(seed: number): () => number {
  let a = seed;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

describe("simulated experiments", () => {
  // A case's own chance of passing: a coin toss, usually right, or some easy and some hard.
  const rates: [string, (i: number) => number][] = [
    ["a coin toss", () => 0.5],
    ["usually right", () => 0.9],
    ["easy and hard cases", (i) => [0.95, 0.6, 0.2][i % 3]!],
  ];
  const draw = (random: () => number, cases: number, n: number, rate: (i: number) => number, gain: number) =>
    Array.from({ length: cases }, (_, i) => {
      const count = (p: number) => Array.from({ length: n }, random).filter((x) => x < p).length;
      return table(count(Math.min(1, rate(i) + gain)), n, count(rate(i)), n);
    });

  it.each(rates)("finds no difference between identical variants at least 95%% of the time: %s", (_n, rate) => {
    const random = seeded(2469);
    for (const [cases, repeats] of [
      [1, 5],
      [5, 3],
      [10, 5],
      [30, 3],
    ] as const) {
      const runs = 600;
      let claimed = 0;
      for (let i = 0; i < runs; i++) {
        const { low, high } = passRateDifferenceInterval(draw(random, cases, repeats, rate, 0));
        if (low > 0 || high < 0) claimed++;
      }
      // Two standard errors of a 5% rate over 600 runs is under 2 points.
      expect(claimed / runs, `${cases} cases x ${repeats}`).toBeLessThan(0.07);
    }
  });

  it("covers a real difference about 95% of the time, and finds it when there are enough trials", () => {
    const random = seeded(7);
    const runs = 500;
    let covered = 0;
    let found = 0;
    for (let i = 0; i < runs; i++) {
      const { low, high } = passRateDifferenceInterval(draw(random, 10, 10, () => 0.6, 0.2));
      if (low <= 0.2 && high >= 0.2) covered++;
      if (low > 0) found++;
    }
    expect(covered / runs).toBeGreaterThan(0.92);
    expect(covered / runs).toBeLessThan(0.98);
    expect(found / runs).toBeGreaterThan(0.75);
  });

  it("shares one 5% between all the comparisons of a report", () => {
    const random = seeded(11);
    const variants = ["base", "a", "b", "c", "d", "e"];
    const runs = 300;
    let claimed = 0;
    for (let i = 0; i < runs; i++) {
      const report = evalReport(
        experiment({ cases: 5, variants, repeats: 5 }, () => (random() < 0.5 ? "pass" : "fail")),
      );
      if (report.comparisons.some((c) => c.verdict !== "not-clear")) claimed++;
    }
    expect(claimed / runs).toBeLessThan(0.075);
  });
});

describe("the report", () => {
  it("calls a variant better, or worse, when the trials support it", () => {
    const wins = (winner: string) =>
      only(experiment({ cases: 4, repeats: 5 }, (t) => (t.variantId === winner ? "pass" : "fail")));
    expect(wins("new")).toMatchObject({
      verdict: "better",
      difference: 1,
      cases: 4,
      betterCases: ["c0", "c1", "c2", "c3"],
      worseCases: [],
      complete: true,
    });
    expect(wins("new").notClear).toBeUndefined();
    expect(wins("base")).toMatchObject({ verdict: "worse", difference: -1, betterCases: [] });
  });

  it.each(["pass", "fail"] as const)("is not clear when every trial is a %s", (all) => {
    const report = evalReport(experiment({ cases: 3, repeats: 4 }, () => all));
    const rate = all === "pass" ? 1 : 0;
    expect(report.variants.map((v) => v.passRate)).toEqual([rate, rate]);
    expect(report.comparisons[0]).toMatchObject({ verdict: "not-clear", notClear: "within-chance", difference: 0 });
    const { low, high } = report.comparisons[0]!.interval!;
    expect(low).toBeLessThan(-0.05);
    expect(high).toBeGreaterThan(0.05);
  });

  it("does not take three lucky runs for an answer", () => {
    const c = only(experiment({ cases: 1, repeats: 3 }, (t) => (t.variantId === "new" ? "pass" : "fail")));
    expect(c).toMatchObject({ verdict: "not-clear", notClear: "within-chance", difference: 1, betterCases: ["c0"] });
  });

  it("reports an experiment in which nothing ran", () => {
    const report = evalReport(experiment({ cases: 2, repeats: 2 }, () => "waiting", "cancelled"));
    expect(report).toMatchObject({ complete: false, state: "cancelled", counts: { planned: 8, unfinished: 8 } });
    expect(report.variants[0]!.passRate).toBeUndefined();
    expect(report.variants[0]!.medianDurationMs).toBeUndefined();
    expect(report.variants[0]!.passRateInterval).toBeUndefined();
    expect(report.variants[0]!.cost).toEqual({ costs: [], of: 0, known: 0 });
    expect(report.comparisons[0]).toMatchObject({
      verdict: "not-clear",
      notClear: "nothing-to-compare",
      notCompared: ["c0", "c1"],
    });
    expect(report.comparisons[0]!.difference).toBeUndefined();
  });

  it("puts every planned trial in one count, and gives the counts by case", () => {
    const results: Result[] = [
      "pass",
      "fail",
      "ungraded",
      { status: "needs-person" },
      { status: "not-run" },
      { status: "timed-out" },
      "waiting",
    ];
    const report = evalReport(
      experiment({ cases: 1, variants: ["base"], repeats: 7 }, (t) => results[t.repeat - 1]!, "cost-limit"),
    );
    const counts = { planned: 7, passed: 1, failed: 2, ungraded: 1, needsPerson: 1, notRun: 1, unfinished: 1 };
    expect(report.counts).toEqual(counts);
    expect(report.cases).toEqual([{ caseId: "c0", variants: [{ variantId: "base", counts }] }]);
    expect(report.variants[0]!.passRate).toBeCloseTo(1 / 3);
    expect(report.comparisons).toEqual([]);
  });

  it("does not let undecided trials make a variant look better", () => {
    // The new variant passes whatever could be graded, but half could not be.
    const half = (result: Result) =>
      only(
        experiment({ cases: 4, repeats: 6 }, (t) =>
          t.variantId === "base" ? (t.repeat <= 3 ? "pass" : "fail") : t.repeat <= 3 ? result : "pass",
        ),
      );
    expect(half("pass").verdict).toBe("better");
    expect(half("ungraded")).toMatchObject({ verdict: "not-clear", notClear: "undecided-trials", difference: 0.5 });
    expect(half({ status: "needs-person" })).toMatchObject({ notClear: "undecided-trials" });
    // Whatever the reason, the half that is missing could be the half it would fail.
    expect(half({ status: "not-run" })).toMatchObject({ verdict: "not-clear", notClear: "undecided-trials" });
  });

  it("compares only cases both have an answer for, and names the others", () => {
    const c = only(
      experiment({ cases: 3, repeats: 5 }, (t) =>
        t.variantId === "new" ? (t.caseId === "c0" ? { status: "not-run" } : "pass") : "fail",
      ),
    );
    expect(c).toMatchObject({ verdict: "better", cases: 2, notCompared: ["c0"], betterCases: ["c1", "c2"] });
  });

  it.each(["cancelled", "cost-limit", "failed", "running"] as const)("says a %s experiment is incomplete", (how) => {
    const stopped = experiment(
      { cases: 4, repeats: 6 },
      (t) => (t.repeat > 5 ? "waiting" : t.variantId === "new" ? "pass" : "fail"),
      how,
    );
    const report = evalReport(stopped);
    expect(report).toMatchObject({ complete: false, state: how });
    expect(report.variants.map((v) => v.complete)).toEqual([false, false]);
    const c = report.comparisons[0]!;
    expect(c.complete).toBe(false);
    expect(describeEvalComparison(c)).toMatch(/^Incomplete experiment\. /);
    // However far ahead a variant is, there is no verdict and no 95% claim: only what was seen.
    expect(c).toMatchObject({ verdict: "not-clear", notClear: how === "running" ? "running" : "incomplete" });
    expect(c.difference).toBe(1);
    expect(c.interval).toBeUndefined();
    expect(report.variants.every((v) => v.passRateInterval === undefined && v.passRate !== undefined)).toBe(true);
    expect(describeEvalComparison(c)).not.toMatch(/95%|(?:better|worse) than base on/);
  });

  it("names no winner when an early lead on the easy cases ends at the cost limit", () => {
    // The easy cases finish first and the new variant wins them all. The budget stops the hard ones,
    // all of which it would have lost.
    const shape = { cases: 8, repeats: 6 };
    const easy = (t: EvalTrialPlan) => Number(t.caseId.slice(1)) < 4;
    const truth = (t: EvalTrialPlan): Result => (easy(t) === (t.variantId === "new") ? "pass" : "fail");
    const stopped = only(experiment(shape, (t) => (easy(t) ? truth(t) : "waiting"), "cost-limit"));
    expect(stopped).toMatchObject({
      verdict: "not-clear",
      notClear: "incomplete",
      difference: 1,
      betterCases: ["c0", "c1", "c2", "c3"],
      notCompared: ["c4", "c5", "c6", "c7"],
    });
    expect(only(experiment(shape, truth))).toMatchObject({ verdict: "not-clear", difference: 0 });
    // The same hole in an experiment that did complete is no better evidence.
    const missing = only(experiment(shape, (t) => (easy(t) ? truth(t) : { status: "not-run" })));
    expect(missing).toMatchObject({ verdict: "not-clear", notClear: "undecided-trials" });
  });

  it("only describes an experiment whose trials shared a workspace", () => {
    const e = experiment({ cases: 4, repeats: 5 }, (t) => (t.variantId === "new" ? "pass" : "fail"));
    e.suite.workspace = "shared";
    const report = evalReport(e);
    expect(report).toMatchObject({ complete: true, workspace: "shared" });
    expect(report.comparisons[0]).toMatchObject({ verdict: "not-clear", notClear: "shared-workspace", difference: 1 });
    expect(report.comparisons[0]!.interval).toBeUndefined();
    expect(report.variants[0]!.passRateInterval).toBeUndefined();
    expect(describeEvalComparison(report.comparisons[0]!)).toMatch(/shared a workspace.*Difference seen/);
  });

  it("is incomplete with a trial unfinished, whatever the journal says", () => {
    const e = experiment({ cases: 1, repeats: 2 }, (t) => (t.repeat === 2 ? "waiting" : "pass"));
    expect(evalReport(e)).toMatchObject({ state: "completed", complete: false });
  });

  it("gives the median time of the trials that ran, and what is known of the cost", () => {
    const usd = (amount: number, costComplete = true) => ({
      usage: { costs: [{ currency: "USD", amount }], costComplete },
    });
    const results: Partial<EvalTrialState>[] = [
      { durationMs: 100, ...usd(1) },
      { durationMs: 300, ...usd(2, false) },
      { durationMs: 200, usage: { costs: [], costComplete: false } },
      { durationMs: 900, status: "timed-out", ...usd(3), attempt: 2 },
      { durationMs: 1, status: "needs-person", ...usd(0.5) },
    ];
    const report = evalReport(experiment({ cases: 1, variants: ["base"], repeats: 5 }, (t) => results[t.repeat - 1]!));
    expect(report.variants[0]).toMatchObject({
      medianDurationMs: 250,
      // The one that was tried twice does not count as known: the first try's cost is gone.
      cost: { costs: [{ currency: "USD", amount: 6.5 }], of: 5, known: 2 },
    });
  });

  it("keeps what judges spent apart from what the variants did", () => {
    const report = evalReport(
      experiment({ cases: 1, variants: ["base"], repeats: 2 }, (t) => ({
        round: 1,
        usage: { costs: [{ currency: "USD", amount: 1 }], costComplete: true },
        grades: [
          {
            graderId: "g",
            verdict: "pass",
            reason: "r",
            judge: {
              agentId: "a",
              rubricRevision: DIGEST,
              ...(t.repeat === 1 ? { usage: { costs: [{ currency: "USD", amount: 0.25 }], costComplete: true } } : {}),
            },
          },
        ],
      })),
    );
    expect(report.variants[0]!.cost.costs).toEqual([{ currency: "USD", amount: 2 }]);
    expect(report.judging).toEqual({ costs: [{ currency: "USD", amount: 0.25 }], of: 2, known: 1 });
  });

  it("gives everything that was spent, as the journal counted it", () => {
    const e = experiment({ cases: 1, repeats: 1 }, () => "pass");
    const spent = [
      { currency: "USD", amount: 4 },
      { currency: "EUR", amount: 1 },
    ];
    expect(evalReport({ ...e, spent }).spent).toEqual([spent[1], spent[0]]);
  });

  it("fails a trial whose workflow failed, whatever its graders liked", () => {
    const e = experiment({ cases: 1, variants: ["base"], repeats: 1 }, () => "pass");
    e.suite.graders = [{ id: "g", type: "text", artifact: "a", contains: "x", ignoreCase: false, required: true }];
    expect(evalReport(e).counts).toMatchObject({ passed: 1 });
    e.trials[0]!.outcome = "failure";
    expect(evalReport(e).counts).toMatchObject({ passed: 0, failed: 1 });
  });

  it("says a comparison in words", () => {
    const say = (repeats: number) =>
      describeEvalComparison(only(experiment({ cases: 1, repeats }, (t) => (t.variantId === "new" ? "pass" : "fail"))));
    expect(say(10)).toMatch(
      /^new is better than base on these cases\. Difference \+100 points, 95% interval \+\d+ to \+100, over 1 case\.$/,
    );
    expect(say(2)).toMatch(/^Not clear whether new is better or worse than base: a difference like this could be/);
  });
});
