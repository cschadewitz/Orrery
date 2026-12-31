/** The Evals surface's words (#2475): what each count, cost, state and refusal may claim. */
import { describe, expect, it } from "vitest";
import type { EvalCountsView, EvalExperimentSummaryView } from "@orrery/protocol";
import {
  besideTrial,
  cannotCompare,
  cellMark,
  cellWords,
  costWords,
  experimentMark,
  experimentNotes,
  failedActWords,
  limitLines,
  passRateWords,
  progressWords,
  refusalIssues,
  refusalWords,
  spentWords,
  targetWords,
  trialCostWords,
  trialEndWords,
  trialsWords,
} from "../src/evals/evals-model.js";
import { LIMITS, planView, seedExperiments, trial } from "./fixtures-evals.js";

/** A no-break space keeps a count with its word; a test reads better without it. */
const plain = (words: string | undefined): string | undefined => words?.replaceAll("\u00a0", " ");
const counts = (patch: Partial<EvalCountsView>): EvalCountsView => ({
  planned: 5,
  passed: 0,
  failed: 0,
  ungraded: 0,
  needsPerson: 0,
  notRun: 0,
  unfinished: 0,
  ...patch,
});
const summary = (patch: Partial<EvalExperimentSummaryView>): EvalExperimentSummaryView => ({
  ...seedExperiments()[1]!.experiment,
  ...patch,
});

describe("a cell", () => {
  it("wears a verdict only when every one of its trials has it", () => {
    expect(cellMark(counts({ passed: 5 }))).toBe("pass");
    expect(cellMark(counts({ failed: 5 }))).toBe("fail");
    expect(cellMark(counts({ unfinished: 5 }))).toBe("unfinished");
    expect(cellMark(counts({ passed: 4, failed: 1 }))).toBeUndefined();
    expect(cellMark(counts({ passed: 4, ungraded: 1 }))).toBeUndefined();
    expect(cellMark(counts({ planned: 0 }))).toBeUndefined();
  });

  it("says every count in words, and leaves none folded into another", () => {
    expect(
      plain(cellWords("late", "b", counts({ passed: 1, failed: 1, needsPerson: 1, notRun: 1, unfinished: 1 }))),
    ).toBe("late, b: 1 of 5 passed, 1 failed, 1 needed a person, 1 did not run, 1 not finished");
  });
});

describe("an experiment", () => {
  it("is held, not running, when nobody is running it, and says why", () => {
    expect(experimentMark(summary({}))).toBe("running");
    expect(experimentMark(summary({ held: "stopped" }))).toBe("held");
    expect(experimentMark(summary({ state: "completed" }))).toBe("completed");
    expect(experimentNotes(summary({ held: "stopped" }))).toEqual([
      "It has stopped, and goes on only when someone continues it.",
    ]);
  });

  it("says that it is being cancelled or graded again, and the daemon's own reason", () => {
    const notes = experimentNotes(
      summary({ cancelling: true, reason: "The disk is full.", regrading: { state: "running", left: 2 } }),
    ).map(plain);
    expect(notes[0]).toContain("being cancelled");
    expect(notes[1]).toBe("The disk is full.");
    expect(notes[2]).toContain("2 trials left");
    expect(plain(experimentNotes(summary({ regrading: { state: "failed", left: 1 } }))[0])).toContain(
      "stopped with 1 trial left",
    );
  });

  it("counts what has finished, and gives no time", () => {
    expect(plain(progressWords(counts({ passed: 1, unfinished: 4 })))).toBe("1 of 5 trials finished");
  });
});

describe("what was spent", () => {
  it("never reads a cost nobody reported as zero, or a partial sum as whole", () => {
    const usd = [{ currency: "USD", amount: 1.5 }];
    expect(costWords({ costs: [], of: 0, known: 0 })).toBeUndefined();
    expect(costWords({ costs: [], of: 3, known: 0 })).toBe("not reported");
    expect(costWords({ costs: [], of: 3, known: 3 })).toBe("nothing");
    expect(costWords({ costs: usd, of: 3, known: 3 })).toBe("~$1.50");
    expect(plain(costWords({ costs: usd, of: 3, known: 2 }))).toBe("~$1.50, not known for 1 of 3 trials");
  });

  it("says the same of one trial", () => {
    expect(trialCostWords(undefined)).toBe("Cost not reported");
    expect(trialCostWords({ costs: [], costComplete: false })).toBe("Cost not reported");
    expect(trialCostWords({ costs: [], costComplete: true })).toBe("No cost");
    expect(trialCostWords({ costs: [{ currency: "USD", amount: 0.12 }], costComplete: false })).toBe(
      "~$0.12 reported, not all of it known",
    );
  });
});

describe("a trial", () => {
  it("says how it stopped apart from how it was graded", () => {
    expect(trialEndWords(trial("a", "b", 1, undefined))).toBe("Not started");
    expect(trialEndWords(trial("a", "b", 1, undefined, { startedAt: "2026-12-25T00:00:00.000Z" }))).toBe("Running");
    expect(trialEndWords(trial("a", "b", 1, "fail"))).toBe("Finished");
    expect(trialEndWords(trial("a", "b", 1, "fail", { outcome: "failure" }))).toBe("Its run ended in failure");
    expect(trialEndWords(trial("a", "b", 1, "fail", { outcome: "cancelled" }))).toBe("Its run was cancelled");
    expect(trialEndWords(trial("a", "b", 1, "fail", { status: "timed-out" }))).toBe("Stopped at its time limit");
  });

  it("is first put beside the same repeat of another version, or another repeat of its own", () => {
    expect(besideTrial(["a", "b"], 3, { variantId: "b", repeat: 2 })).toEqual({ variantId: "a", repeat: 2 });
    expect(besideTrial(["a"], 3, { variantId: "a", repeat: 1 })).toEqual({ variantId: "a", repeat: 2 });
    expect(besideTrial(["a"], 3, { variantId: "a", repeat: 3 })).toEqual({ variantId: "a", repeat: 1 });
    expect(besideTrial(["a"], 1, { variantId: "a", repeat: 1 })).toBeUndefined();
  });
});

describe("a plan", () => {
  it("shows how the number of trials is made", () => {
    expect(plain(trialsWords({ cases: 1, variants: 2, repeats: 3, trials: 6 }))).toBe(
      "6 trials: 1 case × 2 versions × 3 repeats",
    );
  });

  it("says what a cost limit does not stop, and says so when there is none", () => {
    const value = (limits: Parameters<typeof limitLines>[0], name: string): string | undefined =>
      limitLines(limits, "isolated").find((line) => line.name === name)?.value;
    expect(value(LIMITS, "Cost")).toContain("No limit");
    expect(value({ ...LIMITS, maxCostUsd: 5 }, "Cost")).toContain("$5.00");
    expect(value({ ...LIMITS, maxCostUsd: 5 }, "Cost")).toContain("Trials already running go on");
    expect(limitLines(LIMITS, "shared")[0]?.value).toContain("1 trial");
  });

  it("says why no version could come out better", () => {
    const one = planView().variants.slice(0, 1);
    expect(cannotCompare(planView())).toBeUndefined();
    expect(cannotCompare(planView({ canCompare: false }))).toContain("too few trials");
    expect(cannotCompare(planView({ canCompare: false, workspace: "shared" }))).toContain("share a workspace");
    expect(cannotCompare(planView({ canCompare: false, variants: one }))).toContain("one version");
  });

  it("names a workflow with its version, or a prompt", () => {
    expect(targetWords({ workflow: "x", version: "2" })).toBe("Tests workflow x at version 2");
    expect(targetWords({ template: "sdlc/review", agent: { id: "claude" } })).toBe(
      "Tests prompt sdlc/review, given to claude",
    );
    expect(targetWords({ template: "sdlc/review", agent: { role: "reviewer" } })).toBe(
      "Tests prompt sdlc/review, given to the reviewer role",
    );
  });
});

it("gives a rate with its interval, and none where no trial decided", () => {
  const variant = {
    variantId: "a",
    baseline: true,
    complete: true,
    counts: counts({}),
    cost: { costs: [], of: 0, known: 0 },
  };
  expect(passRateWords(variant)).toBeUndefined();
  expect(passRateWords({ ...variant, passRate: 0.6 })).toBe("60%");
  expect(passRateWords({ ...variant, passRate: 0.6, passRateInterval: { low: 0.23, high: 0.88 } })).toBe(
    "60% (23% to 88%)",
  );
});

describe("what an experiment spent", () => {
  const variant = (of: number, known: number) => ({ cost: { costs: [], of, known } });
  const words = (spent: { amount: number; currency: string }[], ...variants: ReturnType<typeof variant>[]) =>
    plain(spentWords({ spent, variants } as unknown as Parameters<typeof spentWords>[0]));
  it("never calls a cost nobody reported zero", () => {
    expect(words([], variant(4, 0), variant(4, 4))).toBe("cost not reported, which does not mean zero");
    expect(words([], variant(4, 4))).toBe("agents reported no cost");
    expect(words([], variant(0, 0))).toBe("no cost reported yet");
    expect(words([{ amount: 1, currency: "USD" }], variant(4, 3))).toMatch(
      /^agents reported spending .*, not known for 1 trial$/,
    );
  });
});

describe("a refusal", () => {
  it("leads with what did not happen, and says a moved connection or a missing right plainly", () => {
    expect(refusalWords("Nothing was started", { code: "EVAL_INVALID", message: "no such suite" })).toBe(
      "Nothing was started: no such suite",
    );
    expect(refusalWords("Nothing was started", { code: "CONNECTION_STALE", message: "x" })).toContain("changed since");
    expect(refusalWords("Nothing was started", { code: "AUTH_FORBIDDEN", message: "x" })).toContain("your access");
  });

  it("says that nothing happened only for an answer that proves it", () => {
    const words = { not: "Not done", unknown: "Not known" };
    for (const code of ["CONNECTION_STALE", "AUTH_FORBIDDEN", "EVAL_INVALID", "RUN_LEASED_ELSEWHERE"])
      expect(failedActWords(words, { code, message: "x" })).toMatch(/^Not done/);
    for (const code of ["AGENT_TRANSPORT", "PROTOCOL_MESSAGE", "INTERNAL", "SOMETHING_NEW"])
      expect(failedActWords(words, { code, message: "x" })).toBe("Not known: x");
  });

  it("lists the problems it carries, and nothing it cannot read", () => {
    const issues = [{ path: "cases", message: "none" }, { message: "bare" }, 3];
    expect(refusalIssues({ code: "EVAL_INVALID", message: "x", details: { issues } })).toEqual([
      { path: "cases", message: "none" },
      { path: "", message: "bare" },
    ]);
    expect(refusalIssues({ code: "EVAL_INVALID", message: "x" })).toEqual([]);
  });
});
