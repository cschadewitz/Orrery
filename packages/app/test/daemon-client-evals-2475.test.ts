/**
 * Evals on `DaemonClient` (#2475, incubating): each `evals.*` call the app makes goes out under its
 * own method name with the params it was given, and its answer is parsed against the protocol's
 * schema. Tested at the client's `call` seam; the daemon's own methods are tested in
 * `@orrery/daemon`.
 */
import { describe, expect, it, vi } from "vitest";
import {
  EVALS_CANCEL_METHOD,
  EVALS_EXPERIMENTS_GET_METHOD,
  EVALS_EXPERIMENTS_LIST_METHOD,
  EVALS_PLAN_METHOD,
  EVALS_START_METHOD,
  EVALS_SUITES_LIST_METHOD,
  EVALS_TRIALS_LIST_METHOD,
} from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const at = "2026-12-24T20:00:00.000Z";
const digest = (digit: string): string => `sha256:${digit.repeat(64)}`;
const experimentId = "exp_01M4M9P6D2S8YB3K7VQ1Z00001";
const suiteId = "refund-answers";
const target = { workflow: "support-answer" };
const limits = { maxTrials: 200, concurrency: 2, trialTimeoutMs: 1_800_000 };
const workflow = { id: "support-answer", version: "3", revision: digest("2") };
const counts = { planned: 1, passed: 1, failed: 0, ungraded: 0, needsPerson: 0, notRun: 0, unfinished: 0 };
const shown = { suiteId, suiteRevision: digest("1"), trials: 1, planRevision: digest("4") };
const summary = {
  experimentId,
  suiteId,
  suiteRevision: digest("1"),
  createdAt: at,
  startedBy: "local-client",
  state: "completed",
  counts,
};
const suite = {
  id: suiteId,
  revision: digest("1"),
  target,
  cases: 1,
  variants: ["current"],
  repeats: 1,
  trials: 1,
  workspace: "isolated",
};
const cost = { costs: [{ currency: "USD", amount: 0.12 }], of: 1, known: 1 };
const report = {
  experimentId,
  suiteId,
  complete: true,
  state: "completed",
  workspace: "isolated",
  repeats: 1,
  counts,
  variants: [{ variantId: "current", baseline: true, complete: true, counts, cost }],
  comparisons: [],
  cases: [{ caseId: "late-refund", variants: [{ variantId: "current", counts }] }],
  judging: { costs: [], of: 0, known: 0 },
  spent: [{ currency: "USD", amount: 0.12 }],
};
const trial = {
  trialId: "late-refund.current.1",
  caseId: "late-refund",
  variantId: "current",
  repeat: 1,
  round: 0,
  attempt: 1,
  status: "finished",
  verdict: "pass",
  grades: [],
};

describe("evals.*", () => {
  it("sends each call under its own method, and refuses an answer that is not the method's", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const answers: Record<string, unknown> = {
      [EVALS_SUITES_LIST_METHOD]: {
        suites: [{ file: `${suiteId}.yaml`, suite, problems: [], warnings: [], omittedProblems: 0 }],
      },
      [EVALS_EXPERIMENTS_LIST_METHOD]: { experiments: [summary], unreadable: [] },
      [EVALS_EXPERIMENTS_GET_METHOD]: {
        experiment: { ...summary, target, variants: [{ variantId: "current", workflow }], limits },
        report,
      },
      [EVALS_TRIALS_LIST_METHOD]: { trials: [trial], total: 1 },
      [EVALS_PLAN_METHOD]: {
        experimentId,
        ...shown,
        target,
        cases: 1,
        repeats: 1,
        variants: [{ variantId: "current", workflow }],
        workspace: "isolated",
        limits,
        judges: [],
        canCompare: false,
        warnings: [],
      },
      [EVALS_START_METHOD]: { experiment: { ...summary, state: "running" } },
      [EVALS_CANCEL_METHOD]: { experiment: { ...summary, state: "cancelled" } },
    };
    const seen: { method: string; params: unknown }[] = [];
    vi.spyOn(client, "call").mockImplementation(
      (method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      },
    );

    expect((await client.evalsSuitesList()).suites[0]?.suite?.id).toBe(suiteId);
    expect((await client.evalsExperimentsList()).experiments[0]?.experimentId).toBe(experimentId);
    expect((await client.evalsExperimentsList({ suiteId })).unreadable).toEqual([]);
    expect((await client.evalsExperimentsGet({ experimentId })).report.counts.passed).toBe(1);
    expect((await client.evalsTrialsList({ experimentId, caseId: "late-refund" })).trials[0]?.verdict).toBe("pass");
    expect((await client.evalsPlan({ suiteId })).planRevision).toBe(shown.planRevision);
    expect((await client.evalsStart({ experimentId, ...shown })).experiment.state).toBe("running");
    expect((await client.evalsCancel({ experimentId })).experiment.state).toBe("cancelled");
    expect(seen).toEqual([
      { method: EVALS_SUITES_LIST_METHOD, params: {} },
      { method: EVALS_EXPERIMENTS_LIST_METHOD, params: {} },
      { method: EVALS_EXPERIMENTS_LIST_METHOD, params: { suiteId } },
      { method: EVALS_EXPERIMENTS_GET_METHOD, params: { experimentId } },
      { method: EVALS_TRIALS_LIST_METHOD, params: { experimentId, caseId: "late-refund" } },
      { method: EVALS_PLAN_METHOD, params: { suiteId } },
      { method: EVALS_START_METHOD, params: { experimentId, ...shown } },
      { method: EVALS_CANCEL_METHOD, params: { experimentId } },
    ]);

    // A malformed answer is refused by the schema, not handed to the renderer.
    for (const method of Object.keys(answers)) answers[method] = { experiments: "no" };
    await expect(client.evalsSuitesList()).rejects.toThrow();
    await expect(client.evalsExperimentsList()).rejects.toThrow();
    await expect(client.evalsExperimentsGet({ experimentId })).rejects.toThrow();
    await expect(client.evalsTrialsList({ experimentId })).rejects.toThrow();
    await expect(client.evalsPlan({ suiteId })).rejects.toThrow();
    await expect(client.evalsStart({ experimentId, ...shown })).rejects.toThrow();
    await expect(client.evalsCancel({ experimentId })).rejects.toThrow();
  });
});
