/** #365: who started, answered and cancelled a run, projected from its log as principal ids only. */
import { describe, expect, it } from "vitest";
import { reduceRun, reduceRunSummary, runSummary, type OrreryEvent } from "@orrery/core";

let seq = 0;
const ev = (type: OrreryEvent["type"], payload: unknown): OrreryEvent =>
  ({ id: `evt_${seq}`, seq: seq++, runId: "run_1", at: `2026-01-01T00:00:0${seq}.000Z`, type, payload }) as OrreryEvent;

function log(actors: boolean): OrreryEvent[] {
  seq = 0;
  const alice = actors ? { actor: { principalId: "alice", credentialId: "cred-a" } } : {};
  const bob = actors ? { actor: { principalId: "bob" } } : {};
  return [
    ev("run.created", {
      ...alice,
      workflowId: "wf",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: {},
    }),
    ev("run.started", {}),
    ev("step.scheduled", { stepRunId: "s1", nodeId: "gate", nodeType: "gate", attempt: 1 }),
    ev("step.started", { stepRunId: "s1", inputArtifactIds: [] }),
    ev("human.requested", {
      stepRunId: "s1",
      requestId: "in_1",
      kind: "decision",
      question: "Ship?",
      options: ["yes"],
    }),
    ev("human.answered", { ...bob, stepRunId: "s1", requestId: "in_1", answer: "yes" }),
    ev("run.cancelled", { ...alice, reason: "stop" }),
  ];
}

describe("run actors (#365)", () => {
  it("projects startedBy, cancelledBy and answeredBy without a credential id", () => {
    const state = reduceRun(log(true));
    expect(state.run.startedBy).toEqual({ principalId: "alice" });
    expect(state.run.cancelledBy).toEqual({ principalId: "alice" });
    expect(state.humanInputs.in_1!.answeredBy).toEqual({ principalId: "bob" });
    const summary = reduceRunSummary(log(true));
    expect(summary).toMatchObject({ startedBy: { principalId: "alice" }, cancelledBy: { principalId: "alice" } });
    expect(runSummary(state)).toEqual(summary);
    expect(JSON.stringify([state.run, summary, state.humanInputs])).not.toContain("cred-a");
  });

  it("reads a log written before actors were recorded unchanged, naming nobody", () => {
    const state = reduceRun(log(false));
    expect(state.run).not.toHaveProperty("startedBy");
    expect(state.run).not.toHaveProperty("cancelledBy");
    expect(state.humanInputs.in_1).not.toHaveProperty("answeredBy");
    expect(state.run.status).toBe("cancelled");
    expect(reduceRunSummary(log(false))).toEqual(runSummary(state));
  });
});
