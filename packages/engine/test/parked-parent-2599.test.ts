/** A container step whose child was answered while a sibling still worked goes on by itself (#2599). */
import { describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { FakeClock, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { builtinExecutors, completed, LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const workflow = (branches: string) => `
id: fan
name: fan
start: s
nodes:
  s: { type: start }
  both:
    type: parallel
    branches:
${branches}
  e: { type: end }
edges: [{ from: s, to: both }, { from: both, to: e }]
`;
const gate = (key: string) => `
      ${key}:
        graph:
          start: s
          nodes: { s: { type: start }, ask: { type: gate, question: "${key}?" }, e: { type: end } }
          edges: [{ from: s, to: ask }, { from: ask, to: e }]`;
const work = `
      work:
        graph:
          start: s
          nodes: { s: { type: start }, w: { type: "custom:work" }, e: { type: end } }
          edges: [{ from: s, to: w }, { from: w, to: e }]`;

function make(yaml: string, stores = memoryStores()) {
  let finish!: () => void;
  const working = new Promise<void>((resolve) => (finish = resolve));
  const counts = { work: 0 };
  const executors = builtinExecutors();
  executors.register({
    type: "custom:work",
    execute: async () => {
      counts.work++;
      await working;
      return completed();
    },
  });
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(yaml)),
    templates: new TemplateRegistry(),
    executors,
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    clock: new FakeClock(),
    humanInput: new PausingHumanInput(),
  });
  return { orchestrator, stores, finish, counts };
}

async function question(orchestrator: Orchestrator, text: string) {
  for (let i = 0; i < 400; i++) {
    const found = (await orchestrator.pendingInputs()).find((input) => input.question === text);
    if (found && (await orchestrator.getSummary(found.runId)).status === "paused") return found;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`'${text}' was never asked`);
}

describe("a parent of an answered child", () => {
  it("goes on when the child ended before the parent parked", async () => {
    const { orchestrator, finish, counts } = make(workflow(gate("ask") + work));
    const runId = await orchestrator.startRun({ workflowId: "fan" });
    const done = orchestrator.run(runId);
    const asked = await question(orchestrator, "ask?");
    await orchestrator.answer(asked.id, "approve");
    expect((await orchestrator.resume(asked.runId)).run).toMatchObject({ id: asked.runId, status: "completed" });
    expect((await orchestrator.getState(runId)).run.status).toBe("running");

    finish();
    const state = await done;
    expect(state.run).toMatchObject({ status: "completed", outcome: "success" });
    // Both children are the ones first started: neither branch ran twice.
    expect(new Set(Object.values(state.steps).flatMap((step) => step.childRunIds)).size).toBe(2);
    expect(counts.work).toBe(1);
  });

  it("goes on when the child ends after the parent parked", async () => {
    const { orchestrator, finish } = make(workflow(gate("ask") + work));
    // Hold the resumed child at its last write until its parent has parked.
    const append = orchestrator.stores.events.append.bind(orchestrator.stores.events);
    let parked!: () => void;
    const parentParked = new Promise<void>((resolve) => (parked = resolve));
    let childId: string | undefined;
    let runId = "";
    orchestrator.stores.events.append = async (event, ...rest) => {
      if (event.type === "run.completed" && event.runId === childId) await parentParked;
      const written = await append(event, ...rest);
      if (event.type === "run.paused" && event.runId === runId) setTimeout(parked, 30);
      return written;
    };
    runId = await orchestrator.startRun({ workflowId: "fan" });
    const first = orchestrator.run(runId);
    const asked = await question(orchestrator, "ask?");
    childId = asked.runId;
    await orchestrator.answer(asked.id, "approve");
    const resumed = orchestrator.resume(asked.runId);
    finish();
    await first;
    expect((await resumed).run).toMatchObject({ id: runId, status: "completed", outcome: "success" });
  });

  it("still waits for another branch's question", async () => {
    const { orchestrator, finish } = make(workflow(gate("one") + gate("two") + work));
    const runId = await orchestrator.startRun({ workflowId: "fan" });
    const done = orchestrator.run(runId);
    const one = await question(orchestrator, "one?");
    await question(orchestrator, "two?");
    await orchestrator.answer(one.id, "approve");
    await orchestrator.resume(one.runId);
    finish();
    expect((await done).run.status).toBe("paused");
    const two = await question(orchestrator, "two?");
    expect(await orchestrator.pendingInputs(runId)).toHaveLength(1);
    await orchestrator.answer(two.id, "approve");
    expect((await orchestrator.resume(two.runId)).run).toMatchObject({ id: runId, status: "completed" });
  });
});
