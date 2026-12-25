// The experiment runner's rules (#2471) over scripted trials: order, limits, retries, stopping and restarting.
import { describe, expect, it } from "vitest";
import {
  EvalEventSchema,
  ExperimentFold,
  evalSuiteRevision,
  newId,
  parseEvalSuite,
  planEvalTrials,
  type EvalEvent,
  type EvalEventInput,
  type EvalSuite,
  type ExperimentState,
} from "@orrery/core";
import { regradeTrial, runExperiment, type TrialJournal, type TrialEnd, type TrialRuns } from "../src/evals/runner.js";

const suiteOf = (limits = "", repeats = 1): EvalSuite =>
  parseEvalSuite(`
id: s
target: { workflow: w }
cases: [{ id: a }, { id: b }]
variants: [{ id: old }, { id: new }]
repeats: ${repeats}
graders: [{ id: done, type: outcome }]
limits: { ${limits} }
`);

/** The journal's own rules in memory, and it can die on an append. */
class Journal implements TrialJournal {
  readonly events: EvalEvent[] = [];
  private readonly experimentId = newId("exp");
  private readonly fold = new ExperimentFold(this.experimentId);
  /** Called before an event is kept; throwing loses it, as a crash would. */
  before: (event: EvalEventInput) => void = () => {};
  /** Called after an event is kept; throwing loses only the answer. */
  after: (event: EvalEventInput) => void = () => {};
  constructor(readonly suite: EvalSuite) {
    this.keep({
      type: "experiment.created",
      suite,
      pins: { suiteRevision: evalSuiteRevision(suite), workflows: {} },
      trials: planEvalTrials(suite),
    });
  }
  private keep(input: EvalEventInput): void {
    const at = "2026-12-25T00:00:00.000Z";
    const event = EvalEventSchema.parse({
      v: 1,
      experimentId: this.experimentId,
      seq: this.events.length,
      at,
      ...input,
    });
    this.fold.apply(event);
    this.events.push(event);
  }
  async append(event: EvalEventInput) {
    this.before(event);
    this.keep(event);
    this.after(event);
    return { state: await this.state(), fresh: true };
  }
  async state(): Promise<ExperimentState> {
    return structuredClone(this.fold.state!);
  }
  of<T extends EvalEvent["type"]>(type: T) {
    return this.events.filter((e): e is Extract<EvalEvent, { type: T }> => e.type === type);
  }
}

/** Runs that end as scripted. `made` is every run that came to exist, in order. */
class Runs implements TrialRuns {
  made: { trialId: string; runId: string }[] = [];
  driven: string[] = [];
  running = 0;
  most = 0;
  partial = new Set<string>();
  constructor(
    readonly end: (trialId: string, signal: AbortSignal, time: number) => Promise<TrialEnd> | TrialEnd = () => ({
      status: "finished",
      outcome: "success",
    }),
  ) {}
  reserve = () => newId("run");
  async find(runId: string) {
    if (this.partial.has(runId)) return "partial" as const;
    return this.made.some((m) => m.runId === runId) ? ("present" as const) : ("absent" as const);
  }
  async drive(
    { trialId }: { trialId: string },
    runId: string,
    { cancel, stop }: { cancel: AbortSignal; stop?: AbortSignal },
  ) {
    const signal = AbortSignal.any([cancel, ...(stop ? [stop] : [])]);
    if ((await this.find(runId)) === "absent") this.made.push({ trialId, runId });
    this.driven.push(trialId);
    this.most = Math.max(this.most, ++this.running);
    try {
      await new Promise((resolve) => setImmediate(resolve));
      return await this.end(trialId, signal, this.driven.filter((t) => t === trialId).length);
    } finally {
      this.running--;
    }
  }
}

const pass = async () => [{ graderId: "done", verdict: "pass" as const, reason: "it ended in success" }];
const never = () => new AbortController().signal;
const go = (journal: Journal, runs: Runs, more: Partial<Parameters<typeof runExperiment>[0]> = {}) =>
  runExperiment({ journal, runs, grade: pass, cancel: never(), ...more });
const untilAborted = (signal: AbortSignal): Promise<TrialEnd> =>
  new Promise((resolve) => {
    const stop = () => resolve({ status: "unknown", usage: { costs: [], costComplete: false } });
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop);
  });
const cost = (amount: number) => ({ costs: [{ currency: "USD", amount }], costComplete: true });

describe("running an experiment", () => {
  it("runs every trial once, in plan order, grades each and ends", async () => {
    const journal = new Journal(suiteOf("", 2));
    const runs = new Runs();
    const state = await go(journal, runs);
    expect(runs.driven).toEqual(planEvalTrials(journal.suite).map((t) => t.trialId));
    expect(state.trials.every((t) => t.status === "finished" && t.round === 1)).toBe(true);
    expect(state.ended?.outcome).toBe("completed");
    expect(runs.most).toBe(1);
  });

  it("runs as many at once as the suite allows, and no more", async () => {
    const runs = new Runs();
    await go(new Journal(suiteOf("concurrency: 3", 3)), runs);
    expect(runs.most).toBe(3);
    expect(runs.made).toHaveLength(12);
  });

  it("does nothing to an experiment that has ended", async () => {
    const journal = new Journal(suiteOf());
    await go(journal, new Runs());
    const runs = new Runs();
    const before = journal.events.length;
    await go(journal, runs);
    expect(runs.driven).toEqual([]);
    expect(journal.events).toHaveLength(before);
  });
});

describe("a trial that goes wrong", () => {
  it("tries one that never ran properly once more, as a new run", async () => {
    const journal = new Journal(suiteOf());
    const runs = new Runs((id, _s, time) =>
      id === "a.old.1" && time === 1
        ? { status: "not-run", reason: "not signed\nin" }
        : { status: "finished", outcome: "success" },
    );
    const state = await go(journal, runs);
    expect(state.trials[0]).toMatchObject({ attempt: 2, status: "finished", round: 1 });
    const started = journal.of("trial.started").filter((e) => e.trialId === "a.old.1");
    expect(new Set(started.map((e) => e.runId)).size).toBe(2);
    expect(journal.of("trial.finished")[0]!.reason).toBe("not signed in");
  });

  it("stops at two, and still completes the experiment", async () => {
    const runs = new Runs((id) =>
      id === "a.old.1" ? { status: "not-run" } : { status: "finished", outcome: "success" },
    );
    const state = await go(new Journal(suiteOf()), runs);
    expect(runs.driven.filter((t) => t === "a.old.1")).toHaveLength(2);
    expect(state.trials[0]).toMatchObject({ status: "not-run", round: 0 });
    expect(state.ended?.outcome).toBe("completed");
  });

  it("keeps a run that failed by its own doing as a result, with how it ended", async () => {
    const runs = new Runs(() => ({ status: "finished", outcome: "failure" }));
    const state = await go(new Journal(suiteOf()), runs);
    expect(runs.made).toHaveLength(4);
    expect(state.trials.every((t) => t.outcome === "failure" && t.round === 1)).toBe(true);
  });

  it("does not repeat one that broke without saying whether it ran", async () => {
    const runs = new Runs((id) => {
      if (id === "a.old.1") throw new Error("socket closed");
      return { status: "finished", outcome: "success" };
    });
    const state = await go(new Journal(suiteOf()), runs);
    expect(runs.driven.filter((t) => t === "a.old.1")).toHaveLength(1);
    expect(state.trials[0]!.status).toBe("unknown");
  });

  it("neither grades nor repeats one that needs a person", async () => {
    const runs = new Runs(() => ({ status: "needs-person", reason: "it asked to run a command" }));
    const journal = new Journal(suiteOf());
    await go(journal, runs);
    expect(runs.driven).toHaveLength(4);
    expect(journal.of("trial.graded")).toEqual([]);
  });

  it("stops one at its time limit and goes on", async () => {
    const runs = new Runs((id, signal) =>
      id === "a.old.1" ? untilAborted(signal) : { status: "finished", outcome: "success" },
    );
    const state = await go(new Journal(suiteOf("trialTimeoutMs: 20")), runs);
    expect(state.trials.map((t) => t.status)).toEqual(["timed-out", "finished", "finished", "finished"]);
    expect(state.ended?.outcome).toBe("completed");
  });
});

describe("stopping", () => {
  it("starts nothing once reported cost reaches the limit, and keeps what was running", async () => {
    const runs = new Runs(() => ({ status: "finished", outcome: "success", usage: cost(1) }));
    const state = await go(new Journal(suiteOf("maxCostUsd: 2", 5)), runs);
    expect(runs.made).toHaveLength(2);
    expect(state.ended?.outcome).toBe("cost-limit");
    expect(state.trials.filter((t) => t.round === 1)).toHaveLength(2);
  });

  it("counts what a failed attempt spent", async () => {
    const runs = new Runs(() => ({ status: "not-run", usage: cost(2) }));
    const state = await go(new Journal(suiteOf("maxCostUsd: 2")), runs);
    expect(runs.made).toHaveLength(1);
    expect(state.ended?.outcome).toBe("cost-limit");
  });

  it("cancels what is running and starts nothing more", async () => {
    const cancel = new AbortController();
    const runs = new Runs((_id, signal) => {
      setImmediate(() => cancel.abort());
      return untilAborted(signal);
    });
    const state = await go(new Journal(suiteOf("concurrency: 2", 3)), runs, { cancel: cancel.signal });
    expect(runs.made).toHaveLength(2);
    expect(runs.running).toBe(0);
    expect(state.trials.filter((t) => t.status === "cancelled")).toHaveLength(2);
    expect(state.ended?.outcome).toBe("cancelled");
  });

  it("stops at a cancel another process recorded, starting nothing after it", async () => {
    const journal = new Journal(suiteOf("concurrency: 1"));
    const actor = { principalId: "p" };
    // Recorded just before the second trial would start.
    let starts = 0;
    journal.before = (event) => {
      if (event.type === "trial.started" && ++starts === 2)
        void journal.append({ type: "experiment.cancelling", actor });
    };
    const state = await go(journal, new Runs());
    expect(state.ended?.outcome).toBe("cancelled");
    expect(journal.of("experiment.ended")[0]).toMatchObject({ actor });
    expect(journal.of("trial.started")).toHaveLength(1);
  });

  it("leaves an experiment open when Orrery stops, and continues the same run after", async () => {
    const journal = new Journal(suiteOf());
    const stop = new AbortController();
    const runs = new Runs((id, signal, time) => {
      if (id !== "b.new.1" || time > 1) return { status: "finished", outcome: "success" };
      stop.abort();
      return untilAborted(signal);
    });
    const left = await go(journal, runs, { stop: stop.signal });
    expect(left.ended).toBeUndefined();
    const state = await go(journal, runs);
    expect(state.ended?.outcome).toBe("completed");
    expect(runs.made).toHaveLength(4);
  });
});

describe("stopping while a trial is graded", () => {
  it("records no grade and no end, and the next start grades it without running it again", async () => {
    const journal = new Journal(suiteOf("concurrency: 1"));
    const runs = new Runs();
    const stop = new AbortController();
    const state = await go(journal, runs, {
      stop: stop.signal,
      grade: async () => {
        stop.abort();
        return undefined;
      },
    });
    expect(state.trials[0]).toMatchObject({ status: "finished", round: 0 });
    expect(state.ended).toBeUndefined();
    expect(journal.of("trial.graded")).toEqual([]);

    const after = await go(journal, runs);
    expect(after.ended?.outcome).toBe("completed");
    expect(journal.of("trial.graded")).toHaveLength(4);
    expect(runs.driven.filter((t) => t === "a.old.1")).toHaveLength(1);
  });

  it("does not end the experiment when the last trial is the one left ungraded", async () => {
    const journal = new Journal(suiteOf("concurrency: 1"));
    const last = (await journal.state()).trials.at(-1)!.plan.trialId;
    const stop = new AbortController();
    const state = await go(journal, new Runs(), {
      stop: stop.signal,
      grade: async (trial) => {
        if (trial.plan.trialId !== last) return pass();
        stop.abort();
        return undefined;
      },
    });
    expect(state.trials.every((t) => t.status === "finished")).toBe(true);
    expect(state.ended).toBeUndefined();
  });
});

describe("a crash at any write", () => {
  // Each trial writes three events and the experiment one more.
  const writes = 4 * 3 + 1;
  // After a write is where a start is recorded and its run does not exist yet.
  const crashes = (["before", "after"] as const).flatMap((when) =>
    Array.from({ length: when === "before" ? writes : writes - 1 }, (_, n) => ({ when, n })),
  );
  it.each(crashes)("$when write $n starts no trial twice and loses none", async ({ when, n }) => {
    const journal = new Journal(suiteOf());
    const runs = new Runs();
    let seen = 0;
    journal[when] = () => {
      if (seen++ >= n) throw new Error("the process died");
    };
    await expect(go(journal, runs)).rejects.toThrow("the process died");
    journal[when] = () => {};
    const state = await go(journal, runs);
    expect(state.ended?.outcome).toBe("completed");
    expect(state.trials.every((t) => t.status === "finished" && t.round === 1)).toBe(true);
    expect(runs.made.map((m) => m.trialId).sort()).toEqual(
      planEvalTrials(journal.suite)
        .map((t) => t.trialId)
        .sort(),
    );
  });

  it("records a start that was cut off part way as unknown, and never repeats it", async () => {
    const journal = new Journal(suiteOf());
    await journal.append({ type: "trial.started", trialId: "a.old.1", attempt: 1, runId: "run_cut" });
    const runs = new Runs();
    runs.partial.add("run_cut");
    const state = await go(journal, runs);
    expect(state.trials[0]!.status).toBe("unknown");
    expect(runs.driven).not.toContain("a.old.1");
    expect(state.ended?.outcome).toBe("completed");
  });
});

describe("grading again", () => {
  it("adds a round and runs nothing", async () => {
    const journal = new Journal(suiteOf());
    await go(journal, new Runs());
    const state = await regradeTrial(
      journal,
      "a.old.1",
      async () => [{ graderId: "done", verdict: "fail", reason: "on reflection" }],
      { cancel: never() },
    );
    expect(state.trials[0]).toMatchObject({ round: 2, grades: [{ verdict: "fail" }] });
    expect(journal.of("trial.graded").filter((e) => e.trialId === "a.old.1")).toHaveLength(2);
  });
});
