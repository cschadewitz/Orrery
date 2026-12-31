/**
 * An agent turn that Orrery cuts off at its time limit (#2671), with an agent that answers the
 * cancel properly. (`wedged-agent.e2e.test.ts` has the agent that does not.)
 */
import { rm } from "node:fs/promises";
import { afterAll, describe, expect, it } from "vitest";
import { parseWorkflow, WorkflowRegistry } from "@orrery/core";
import { harness } from "./helpers.js";

const dirs: string[] = [];
afterAll(async () => {
  for (const d of dirs) await rm(d, { recursive: true, force: true });
});

const PLAN = "{ kind: plan, path: .orrery/plan.md }";
const OPTIONAL_NOTES = "{ kind: notes, path: .orrery/notes.md, required: false }";
const LIMIT_MS = 2_000;

const workflows = (produces: string) =>
  new WorkflowRegistry().register(
    parseWorkflow(`
id: limit
name: time limit
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: scripted
    prompt: "Do the work."
    completion: { maxFollowUps: 0, maxAttempts: 1, timeoutMs: ${LIMIT_MS} }
    produces: [${produces}]
  after: { type: agent, agent: scripted, prompt: "Build on it." }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: after }, { from: after, to: e }]
`),
  );

async function run(produces: string, kinds: Parameters<typeof harness>[0]["kinds"]) {
  const h = await harness({ kinds }, { workflows: workflows(produces) });
  dirs.push(h.dir);
  const state = await h.orchestrator.startAndRun({ workflowId: "limit" });
  const steps = state.stepOrder.map((id) => state.steps[id]!);
  const turn = (await h.orchestrator.events(state.run.id)).find((e) => e.type === "agent.turn.completed");
  return { state, work: steps.find((s) => s.nodeId === "work")!, nodes: steps.map((s) => s.nodeId), turn };
}

describe("a turn over its time limit", () => {
  it("fails the step, and the next step does not run", async () => {
    const { state, work, nodes, turn } = await run(OPTIONAL_NOTES, { notes: [{ delayMs: 60_000, body: "late" }] });
    expect(turn?.payload).toMatchObject({ stopReason: "cancelled" });
    expect(work.status).toBe("failed");
    expect(work.error).toMatchObject({ code: "STEP_TIMEOUT", details: { timeoutMs: LIMIT_MS } });
    expect(work.error?.message).toMatch(/went over its time limit of 2000 ms/);
    expect(state.run.status).toBe("failed");
    expect(nodes).not.toContain("after");
  }, 60_000);

  it("leaves a step whose required deliverable is there to that check", async () => {
    const { state, work, turn } = await run(`${PLAN}, ${OPTIONAL_NOTES}`, {
      plan: [{ body: "# Plan\n\nWritten in time." }],
      notes: [{ delayMs: 60_000, body: "late" }],
    });
    expect(turn?.payload).toMatchObject({ stopReason: "cancelled" });
    expect(work.status, JSON.stringify(work.error)).toBe("completed");
    expect(state.run.status).toBe("completed");
  }, 60_000);

  it("fails a step whose required deliverable is missing for that reason", async () => {
    const { work } = await run(PLAN, { plan: [{ delayMs: 60_000, body: "late" }] });
    expect(work.error?.code).toBe("ARTIFACT_MISSING");
  }, 60_000);
});
