// Folding an experiment's journal (#2466): what may follow what, and the state it leaves.
import { describe, expect, it } from "vitest";
import {
  EvalEventSchema,
  EvalSuiteSchema,
  ExperimentFold,
  experimentRefusal,
  planEvalTrials,
  reduceExperiment,
  type EvalEvent,
  type EvalEventInput,
} from "../src/index.js";

const ID = "exp_01JF0000000000000000000000";
const digest = `sha256:${"a".repeat(64)}`;
const suite = EvalSuiteSchema.parse({
  id: "greets",
  target: { workflow: "hello" },
  cases: [
    { id: "one", graders: [{ id: "polite", type: "text", artifact: "note", contains: "please" }] },
    { id: "two" },
  ],
  repeats: 1,
  graders: [{ id: "done", type: "outcome" }],
});
const created = {
  type: "experiment.created",
  suite,
  pins: { suiteRevision: digest, workflows: { baseline: { id: "hello", version: "1", revision: digest } } },
  trials: planEvalTrials(suite),
} satisfies EvalEventInput;
const ONE = "one.baseline.1";
const TWO = "two.baseline.1";
const started = (trialId: string, runId: string, attempt = 1): EvalEventInput => ({
  type: "trial.started",
  trialId,
  attempt,
  runId,
});
const usd = (amount: number) => ({ costs: [{ currency: "USD", amount }], costComplete: true });
const finished = (
  trialId: string,
  more: Partial<Extract<EvalEventInput, { type: "trial.finished" }>> = {},
): EvalEventInput => ({
  type: "trial.finished",
  trialId,
  attempt: 1,
  status: "finished",
  ...(more.status ? {} : { outcome: "success" }),
  ...more,
});
const graded = (trialId: string, round: number, ...graderIds: string[]): EvalEventInput => ({
  type: "trial.graded",
  trialId,
  attempt: 1,
  round,
  grades: graderIds.map((graderId) => ({ graderId, verdict: "pass", reason: `round ${round}` })),
});
const ended = (outcome: "completed" | "cancelled" | "cost-limit" | "failed"): EvalEventInput => ({
  type: "experiment.ended",
  outcome,
});

const at = (seq: number) => `2026-12-25T00:00:${String(seq).padStart(2, "0")}.000Z`;
const journal = (...inputs: EvalEventInput[]): EvalEvent[] =>
  inputs.map((input, seq) => EvalEventSchema.parse({ ...input, v: 1, experimentId: ID, seq, at: at(seq) }));
const fold = (...inputs: EvalEventInput[]) => reduceExperiment(journal(...inputs))!;
/** Why the last of `inputs` is refused; the ones before it must apply. */
const refusal = (...inputs: EvalEventInput[]) => {
  const events = journal(...inputs);
  const last = events.pop()!;
  const replay = new ExperimentFold(ID);
  for (const event of events) replay.apply(event);
  const before = structuredClone(replay.state);
  try {
    replay.apply(last);
  } catch (error) {
    expect(replay.state).toEqual(before);
    return experimentRefusal(error);
  }
  return undefined;
};

describe("an experiment folded from its journal", () => {
  it("is nothing before it is created, and then holds the plan with every trial waiting", () => {
    expect(reduceExperiment([])).toBeUndefined();
    expect(fold(created)).toMatchObject({
      experimentId: ID,
      createdAt: at(0),
      suite: { id: "greets" },
      trials: [
        { plan: { trialId: ONE }, attempt: 0, round: 0, grades: [] },
        { plan: { trialId: TWO }, attempt: 0, round: 0, grades: [] },
      ],
      spent: [],
      seq: 0,
    });
  });

  it("follows trials to their end", () => {
    const state = fold(
      created,
      started(ONE, "run_1"),
      started(TWO, "run_2"),
      finished(TWO, { status: "timed-out", reason: "ran out of time", durationMs: 900 }),
      finished(ONE, { usage: usd(1) }),
      graded(ONE, 1, "done", "polite"),
      ended("completed"),
    );
    expect(state.trials).toMatchObject([
      {
        runId: "run_1",
        startedAt: at(1),
        finishedAt: at(4),
        status: "finished",
        outcome: "success",
        round: 1,
        grades: [{}, {}],
      },
      { runId: "run_2", startedAt: at(2), finishedAt: at(3), status: "timed-out", reason: "ran out of time" },
    ]);
    expect(state.ended).toEqual({ at: at(6), outcome: "completed" });
    expect(state.seq).toBe(6);
  });

  it("starts a trial once more only when it never ran, and forgets the first attempt's result", () => {
    const failed = finished(ONE, { status: "not-run", reason: "signed out", durationMs: 5, usage: usd(1) });
    const state = fold(created, started(ONE, "run_1"), failed, started(ONE, "run_2", 2));
    expect(state.trials[0]).toEqual({
      plan: expect.anything(),
      attempt: 2,
      runId: "run_2",
      startedAt: at(3),
      round: 0,
      grades: [],
    });
    expect(state.spent).toEqual([{ currency: "USD", amount: 1 }]);

    expect(refusal(created, started(ONE, "run_1"), started(ONE, "run_2"))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), started(ONE, "run_2", 2))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), finished(ONE), started(ONE, "run_2", 2))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), failed, started(ONE, "run_2", 1))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1", 2))).toBe("trial");
  });

  it("never gives two trials one run, also not a run an earlier attempt had", () => {
    expect(refusal(created, started(ONE, "run_1"), started(TWO, "run_1"))).toBe("event");
    const failed = finished(ONE, { status: "not-run" });
    expect(refusal(created, started(ONE, "run_1"), failed, started(ONE, "run_2", 2), started(TWO, "run_1"))).toBe(
      "event",
    );
  });

  it("finishes only a running trial", () => {
    expect(refusal(created, finished(ONE))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), finished(ONE, { attempt: 2 }))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), finished(ONE), finished(ONE))).toBe("trial");
  });

  it("grades a finished trial in rounds, the latest counting, also after the end", () => {
    const ran = [created, started(ONE, "run_1"), finished(ONE)];
    const state = fold(...ran, graded(ONE, 1, "done", "polite"), ended("cancelled"), graded(ONE, 2, "done"));
    expect(state.trials[0]).toMatchObject({ round: 2, grades: [{ graderId: "done", reason: "round 2" }] });

    expect(refusal(...ran, graded(ONE, 2, "done"))).toBe("trial");
    expect(refusal(...ran, graded(ONE, 1, "done"), graded(ONE, 1, "done"))).toBe("trial");
    expect(refusal(...ran, graded(ONE, 1, "done", "done"))).toBe("event");
    expect(refusal(...ran, graded(ONE, 1, "other"))).toBe("event");
    expect(refusal(created, started(ONE, "run_1"), graded(ONE, 1, "done"))).toBe("trial");
    // `polite` is the other case's own grader.
    expect(refusal(created, started(TWO, "run_1"), finished(TWO), graded(TWO, 1, "polite"))).toBe("event");
    const stopped = finished(ONE, { status: "needs-person" });
    expect(refusal(created, started(ONE, "run_1"), stopped, graded(ONE, 1, "done"))).toBe("trial");
  });

  it("counts all that was spent: every attempt and every round of judging, by currency", () => {
    const judged = (round: number, currency: string): EvalEventInput => ({
      type: "trial.graded",
      trialId: ONE,
      attempt: 2,
      round,
      grades: [
        {
          graderId: "done",
          verdict: "pass",
          reason: "ok",
          judge: {
            agentId: "claude",
            rubricRevision: digest,
            usage: { costs: [{ currency, amount: 0.5 }], costComplete: true },
          },
        },
      ],
    });
    const state = fold(
      created,
      started(ONE, "run_1"),
      finished(ONE, { status: "not-run", usage: usd(1) }),
      started(ONE, "run_2", 2),
      finished(ONE, { attempt: 2, usage: usd(2) }),
      judged(1, "USD"),
      judged(2, "EUR"),
    );
    expect(state.spent).toEqual([
      { currency: "USD", amount: 3.5 },
      { currency: "EUR", amount: 0.5 },
    ]);
  });

  it("ends with no trial left running, and is completed only when every trial was taken to its end", () => {
    expect(fold(created, ended("cost-limit")).ended?.outcome).toBe("cost-limit");
    expect(refusal(created, started(ONE, "run_1"), ended("cancelled"))).toBe("trial");
    expect(refusal(created, started(ONE, "run_1"), finished(ONE), ended("completed"))).toBe("trial");
    expect(refusal(created, ended("cancelled"), started(ONE, "run_1"))).toBe("ended");
    expect(refusal(created, ended("cancelled"), ended("cancelled"))).toBe("ended");
  });

  it("starts nothing once somebody asked it to stop, and lets what is running end", () => {
    const cancelling = (principalId: string): EvalEventInput => ({
      type: "experiment.cancelling",
      actor: { principalId },
    });
    expect(refusal(created, cancelling("a"), started(ONE, "run_1"))).toBe("cancelling");
    const state = fold(
      ...[created, started(ONE, "run_1"), cancelling("a"), cancelling("b")],
      ...[finished(ONE, { status: "cancelled" }), ended("cancelled")],
    );
    // The first to ask is who it was.
    expect(state.cancelling).toEqual({ at: at(2), actor: { principalId: "a" } });
    expect(state.ended?.outcome).toBe("cancelled");
    expect(refusal(created, ended("cancelled"), cancelling("a"))).toBe("ended");
  });

  it("refuses a second creation, anything before the first, and a plan that is not the suite's", () => {
    expect(refusal(created, created)).toBe("exists");
    expect(refusal(started(ONE, "run_1"))).toBe("missing");
    expect(refusal(created, started("three.baseline.1", "run_1"))).toBe("event");
    const [first] = created.trials;
    expect(refusal({ ...created, trials: [first!, first!] })).toBe("event");
    expect(refusal({ ...created, trials: [first!] })).toBe("event"); // The other case's trial is left out.
    expect(refusal({ ...created, trials: created.trials.toReversed() })).toBeUndefined();
    expect(refusal({ ...created, trials: [{ ...first!, trialId: TWO }] })).toBe("event");
    expect(refusal({ ...created, trials: [{ ...first!, trialId: "one.baseline.2", repeat: 2 }] })).toBe("event");
    expect(refusal({ ...created, trials: [{ ...first!, trialId: "six.baseline.1", caseId: "six" }] })).toBe("event");
  });

  it("refuses a gap in the sequence and another experiment's event", () => {
    const [first, second] = journal(created, started(ONE, "run_1"));
    expect(() => reduceExperiment([first!, { ...second!, seq: 2 }])).toThrow("expected seq 1");
    expect(() => reduceExperiment([first!, { ...second!, experimentId: ID.replace(/0$/, "1") }])).toThrow("belongs to");
  });
});
