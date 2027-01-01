/**
 * Eval suites and experiments, as a daemon with the `evals` flag on would keep them (#2475): a small
 * store scripted over the fake bridge's `evals.*` methods, for the Evals surface's tests.
 *
 * It behaves as `packages/daemon/src/evals/service.ts` does where the surface can tell: experiments
 * come newest first and a page ends with a cursor, a start of an experiment that exists continues
 * it, a start of a suite that changed since its plan is `REVISION_STALE`, a cancel marks the
 * experiment before it ends, and every change is an `evals.changed` that carries only the id. The
 * counts of an experiment, its versions and its cases all come from its trials, so they agree.
 */
import {
  EVALS_READ_METHODS,
  EVALS_WRITE_METHODS,
  type EvalCountsView,
  type EvalExperimentSummaryView,
  type EvalReportView,
  type EvalSuiteView,
  type EvalTrialView,
  type EvalsExperimentsGetResult,
  type EvalsPlanResult,
  type EvalsExperimentsListParams,
  type EvalsStartParams,
  type EvalsTrialsListParams,
  type ProtocolError,
} from "@orrery/protocol";
import type { BridgeResult } from "../../src/bridge.js";
import type { FakeBridge } from "./fake-bridge.js";

export const digest = (n: number): string => `sha256:${String(n).padStart(64, "0")}`;
export const experimentId = (n: number): string => `exp_01M4M9P6D2S8YB3K7VQ1Z${String(n).padStart(5, "0")}`;

export const LIMITS = { maxTrials: 200, concurrency: 2, trialTimeoutMs: 30 * 60_000 } as const;
export const SUITE_ID = "refund-answers";
export const DONE_ID = experimentId(1);
export const RUNNING_ID = experimentId(2);

export function suiteView(patch: Partial<NonNullable<EvalSuiteView["suite"]>> = {}): EvalSuiteView {
  const suite = {
    id: SUITE_ID,
    name: "Refund answers",
    description: "Does the support flow answer refund questions by the policy?",
    revision: digest(1),
    target: { workflow: "support-answer" },
    cases: 3,
    variants: ["current", "shorter-prompt"],
    repeats: 2,
    trials: 12,
    workspace: "isolated" as const,
    ...patch,
  };
  return { file: `${suite.id}.yaml`, suite, problems: [], warnings: [], omittedProblems: 0 };
}

export const BROKEN: EvalSuiteView = {
  file: "broken.yaml",
  problems: [{ path: "cases[0].id", message: "a case needs an id" }],
  warnings: [],
  omittedProblems: 2,
};

type Verdict = NonNullable<EvalTrialView["verdict"]>;

/** One trial. No verdict is one that has not finished. */
export function trial(
  caseId: string,
  variantId: string,
  repeat: number,
  verdict: Verdict | undefined,
  patch: Partial<EvalTrialView> = {},
): EvalTrialView {
  const base = { trialId: `${caseId}.${variantId}.${repeat}`, caseId, variantId, repeat, round: 0 };
  if (verdict === undefined) return { ...base, attempt: 0, grades: [], ...patch };
  const graded = verdict === "pass" || verdict === "fail";
  return {
    ...base,
    attempt: 1,
    runId: `run_01M4M9P6D2S8YB3K7V${caseId.length}${variantId.length}${repeat}`,
    startedAt: "2026-12-24T20:00:00.000Z",
    finishedAt: "2026-12-24T20:01:05.000Z",
    durationMs: 65_000,
    status: verdict === "needs-person" || verdict === "not-run" ? verdict : "finished",
    outcome: graded ? "success" : undefined,
    verdict,
    usage: { costs: [{ currency: "USD", amount: 0.12 }], costComplete: true },
    grades: graded
      ? [
          {
            graderId: "follows-policy",
            verdict,
            score: verdict === "pass" ? 1 : 0.2,
            reason: verdict === "pass" ? "It names the 30-day window." : "It promises a refund after 60 days.",
            required: true,
            judge: { agentId: "claude", model: "opus", rubricRevision: digest(9) },
          },
          { graderId: "is-short", verdict: "fail", reason: "It is 240 words long.", required: false },
        ]
      : [],
    ...patch,
  };
}

const count = (trials: readonly EvalTrialView[]): EvalCountsView => {
  const of = (verdict: Verdict | undefined): number => trials.filter((one) => one.verdict === verdict).length;
  return {
    planned: trials.length,
    passed: of("pass"),
    failed: of("fail"),
    ungraded: of("ungraded"),
    needsPerson: of("needs-person"),
    notRun: of("not-run"),
    unfinished: of(undefined),
  };
};

export interface StoredExperiment {
  experiment: EvalsExperimentsGetResult["experiment"];
  comparisons: EvalReportView["comparisons"];
  trials: EvalTrialView[];
}

export function stored(
  id: string,
  trials: EvalTrialView[],
  patch: Partial<StoredExperiment["experiment"]> = {},
  comparisons: EvalReportView["comparisons"] = [],
): StoredExperiment {
  const variants = [...new Set(trials.map((one) => one.variantId))];
  return {
    trials,
    comparisons,
    experiment: {
      experimentId: id,
      suiteId: SUITE_ID,
      suiteName: "Refund answers",
      suiteRevision: digest(1),
      createdAt: "2026-12-24T19:59:00.000Z",
      startedBy: "local-client",
      state: "completed",
      counts: count(trials),
      target: { workflow: "support-answer" },
      variants: variants.map((variantId, index) => ({
        variantId,
        workflow: { id: "support-answer", version: String(index + 3), revision: digest(index + 20) },
      })),
      limits: { ...LIMITS },
      ...patch,
    },
  };
}

function reportOf({ experiment, trials, comparisons }: StoredExperiment): EvalReportView {
  const by = (pick: (one: EvalTrialView) => boolean): EvalTrialView[] => trials.filter(pick);
  const variantIds = [...new Set(trials.map((one) => one.variantId))];
  const caseIds = [...new Set(trials.map((one) => one.caseId))];
  const complete = experiment.state === "completed";
  return {
    experimentId: experiment.experimentId,
    suiteId: experiment.suiteId,
    complete,
    state: experiment.state,
    workspace: "isolated",
    repeats: Math.max(...trials.map((one) => one.repeat)),
    counts: count(trials),
    variants: variantIds.map((variantId, index) => {
      const mine = by((one) => one.variantId === variantId);
      const counts = count(mine);
      const decided = counts.passed + counts.failed;
      const ran = mine.filter((one) => one.runId !== undefined);
      const costs = ran.flatMap((one) => one.usage?.costs ?? []);
      return {
        variantId,
        baseline: index === 0,
        complete,
        counts,
        ...(decided === 0
          ? {}
          : {
              passRate: counts.passed / decided,
              passRateInterval: { low: 0.23, high: 0.88 },
              medianDurationMs: 65_000,
            }),
        cost: {
          costs:
            costs.length === 0 ? [] : [{ currency: "USD", amount: costs.reduce((sum, cost) => sum + cost.amount, 0) }],
          of: ran.length,
          known: ran.filter((one) => one.usage?.costComplete === true).length,
        },
      };
    }),
    comparisons,
    cases: caseIds.map((caseId) => ({
      caseId,
      variants: variantIds.map((variantId) => ({
        variantId,
        counts: count(by((one) => one.caseId === caseId && one.variantId === variantId)),
      })),
    })),
    judging: { costs: [{ currency: "USD", amount: 0.03 }], of: 1, known: 1 },
    spent: trials.some((one) => one.usage !== undefined) ? [{ currency: "USD", amount: 1.2 }] : [],
  };
}

export const WORSE_TEXT =
  "shorter-prompt is worse than current on these cases. Difference -50 points, 95% interval -80 to -20, over 3 cases.";

/** A finished experiment whose shorter prompt is worse, and one still going. */
export function seedExperiments(): StoredExperiment[] {
  return [
    stored(
      DONE_ID,
      [
        trial("late-refund", "current", 1, "pass"),
        trial("late-refund", "current", 2, "pass"),
        trial("late-refund", "shorter-prompt", 1, "fail"),
        trial("late-refund", "shorter-prompt", 2, "pass"),
        trial("no-receipt", "current", 1, "pass"),
        trial("no-receipt", "current", 2, "ungraded", { reason: "The judge gave no answer." }),
        trial("no-receipt", "shorter-prompt", 1, "needs-person", { reason: "It asked which policy applies." }),
        trial("no-receipt", "shorter-prompt", 2, "fail", { usage: { costs: [], costComplete: false } }),
        trial("gift-card", "current", 1, "pass"),
        trial("gift-card", "current", 2, "pass"),
        trial("gift-card", "shorter-prompt", 1, "fail", { status: "timed-out", outcome: undefined, grades: [] }),
        trial("gift-card", "shorter-prompt", 2, "not-run", { runId: undefined, usage: undefined }),
      ],
      { endedAt: "2026-12-24T20:20:00.000Z" },
      [
        {
          variantId: "shorter-prompt",
          baselineId: "current",
          complete: true,
          verdict: "worse",
          difference: -0.5,
          interval: { low: -0.8, high: -0.2 },
          cases: 3,
          betterCases: [],
          worseCases: ["late-refund", "gift-card"],
          notCompared: [],
          text: WORSE_TEXT,
        },
      ],
    ),
    stored(
      RUNNING_ID,
      [
        trial("late-refund", "current", 1, "pass"),
        trial("late-refund", "shorter-prompt", 1, undefined, {
          attempt: 1,
          runId: "run_01M4M9P6D2S8YB3K7V99999",
          startedAt: "2026-12-25T01:00:00.000Z",
        }),
      ],
      { state: "running", createdAt: "2026-12-25T00:59:00.000Z" },
      [
        {
          variantId: "shorter-prompt",
          baselineId: "current",
          complete: false,
          verdict: "not-clear",
          notClear: "running",
          cases: 0,
          betterCases: [],
          worseCases: [],
          notCompared: ["late-refund"],
          text: "Incomplete experiment. Not clear whether shorter-prompt is better or worse than current: the experiment is still running.",
        },
      ],
    ),
  ];
}

export function planView(patch: Partial<EvalsPlanResult> = {}): EvalsPlanResult {
  return {
    experimentId: experimentId(50),
    suiteId: SUITE_ID,
    suiteRevision: digest(1),
    trials: 12,
    planRevision: digest(40),
    suiteName: "Refund answers",
    target: { workflow: "support-answer" },
    cases: 3,
    repeats: 2,
    variants: [
      { variantId: "current", workflow: { id: "support-answer", version: "3", revision: digest(20) } },
      {
        variantId: "shorter-prompt",
        description: "Half the instructions",
        workflow: { id: "support-answer", version: "4", revision: digest(21) },
      },
    ],
    workspace: "isolated",
    limits: { ...LIMITS },
    judges: [{ graderId: "follows-policy", agentId: "claude", model: "opus", artifacts: ["answer.md"] }],
    canCompare: true,
    warnings: [],
    ...patch,
  };
}

export interface EvalStore {
  suites: EvalSuiteView[];
  /** Newest last. */
  experiments: StoredExperiment[];
  /** What `evals.plan` answers. */
  plan: EvalsPlanResult;
  /** How many experiments a page of the list holds. */
  pageSize: number;
  /** Change an experiment and push `evals.changed`, as the daemon does. */
  change: (id: string, change: (one: StoredExperiment) => void) => void;
  /** Answer one method with an error, or stop with `undefined`. */
  refuse: (method: string, error: ProtocolError | undefined) => void;
  /** Let one method act and lose its answer, as a dropped connection does; or stop. */
  lose: (method: string, lost: boolean) => void;
}

const ok = <T>(result: T): BridgeResult<T> => ({ ok: true, result });

/** What the main process answers when the daemon took a call and its reply never came (`handle`). */
export const LOST: ProtocolError = { code: "AGENT_TRANSPORT", message: "fetch failed" };

/** Script `fake` to keep suites and experiments, and list `methods` on its connection. */
export function installEvals(
  fake: FakeBridge,
  methods: readonly string[] = [...EVALS_READ_METHODS, ...EVALS_WRITE_METHODS],
): EvalStore {
  const refusals = new Map<string, ProtocolError>();
  const losing = new Set<string>();
  const notify = (id: string): void =>
    fake.notify({
      kind: "notification",
      method: "evals.changed",
      params: { subscriptionId: "sub_1", experimentId: id, at: "2026-12-25T01:00:00.000Z" },
    });
  const store: EvalStore = {
    suites: [suiteView(), BROKEN],
    experiments: seedExperiments(),
    plan: planView(),
    pageSize: 50,
    change: (id, change) => {
      const one = find(id);
      if (one === undefined) throw new Error(`no experiment ${id}`);
      change(one);
      one.experiment = { ...one.experiment, counts: count(one.trials) };
      notify(id);
    },
    lose: (method, lost) => void (lost ? losing.add(method) : losing.delete(method)),
    refuse: (method, error) => void (error === undefined ? refusals.delete(method) : refusals.set(method, error)),
  };
  const find = (id: string): StoredExperiment | undefined =>
    store.experiments.find((one) => one.experiment.experimentId === id);
  const missing = (id: string): BridgeResult<never> => ({
    ok: false,
    error: { code: "EXPERIMENT_INVALID", message: `no experiment ${id}`, details: { reason: "missing" } },
  });
  const summary = ({ experiment }: StoredExperiment): EvalExperimentSummaryView => {
    const { target: _target, variants: _variants, limits: _limits, ...rest } = experiment;
    return rest;
  };
  const guard =
    <P, R>(method: string, answer: (params: P) => BridgeResult<R>) =>
    (params: P): BridgeResult<R> => {
      const error = refusals.get(method);
      if (error !== undefined) return { ok: false, error };
      const answered = answer(params);
      return losing.has(method) ? { ok: false, error: LOST } : answered;
    };

  fake.script({
    "evals.suites.list": guard("evals.suites.list", () => ok({ suites: store.suites })),
    "evals.experiments.list": guard("evals.experiments.list", (params: EvalsExperimentsListParams) => {
      const { suiteId, cursor } = params;
      const all = store.experiments
        .map(summary)
        .filter((one) => suiteId === undefined || one.suiteId === suiteId)
        .filter((one) => cursor === undefined || one.experimentId < cursor)
        .sort((a, b) => (a.experimentId < b.experimentId ? 1 : -1));
      const page = all.slice(0, store.pageSize);
      return ok({
        experiments: page,
        unreadable: [],
        ...(all.length > page.length ? { nextCursor: page.at(-1)!.experimentId } : {}),
      });
    }),
    "evals.experiments.get": guard("evals.experiments.get", ({ experimentId: id }: { experimentId: string }) => {
      const one = find(id);
      return one === undefined ? missing(id) : ok({ experiment: one.experiment, report: reportOf(one) });
    }),
    "evals.trials.list": guard("evals.trials.list", (params: EvalsTrialsListParams) => {
      const one = find(params.experimentId);
      if (one === undefined) return missing(params.experimentId);
      const trials = one.trials.filter(
        (t) =>
          (params.caseId === undefined || t.caseId === params.caseId) &&
          (params.variantId === undefined || t.variantId === params.variantId),
      );
      return ok({ trials, total: trials.length });
    }),
    "evals.plan": guard("evals.plan", () => ok(store.plan)),
    "evals.start": guard("evals.start", (params: EvalsStartParams) => {
      let one = find(params.experimentId);
      if (one !== undefined) {
        const { held: _held, ...rest } = one.experiment;
        one.experiment = rest;
      } else {
        if (params.planRevision !== store.plan.planRevision) {
          return {
            ok: false,
            error: { code: "REVISION_STALE", message: "the suite changed", details: { changed: ["plan"] } },
          } as const;
        }
        one = stored(params.experimentId, [trial("late-refund", "current", 1, undefined)], { state: "running" });
        store.experiments.push(one);
      }
      notify(params.experimentId);
      return ok({ experiment: summary(one) });
    }),
    "evals.cancel": guard("evals.cancel", ({ experimentId: id }: { experimentId: string }) => {
      const one = find(id);
      if (one === undefined) return missing(id);
      one.experiment = { ...one.experiment, cancelling: true };
      notify(id);
      return ok({ experiment: summary(one) });
    }),
  });
  fake.connect({ authority: 1, ...fake.connection, methods: [...(fake.connection.methods ?? []), ...methods] });
  return store;
}
