/** Request settlement follows the outcome, and returns the exact persisted document. */
import { expect, it } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import { parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, ProgramService } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { completed } from "../src/executors/types.js";

it.each([
  ["success", "completed"],
  ["failure", "failed"],
  ["execution", "failed"],
  ["cancelled", "cancelled"],
  ["paused", "decomposing"],
])("settles %s as %s", async (outcome, expected) => {
  const stores = memoryStores();
  const node =
    outcome === "execution"
      ? '{ type: agent, agent: missing, prompt: "work" }'
      : outcome === "paused"
        ? '{ type: gate, question: "Continue?", options: [yes, no] }'
        : `{ type: end, outcome: ${outcome === "failure" ? "failure" : "success"} }`;
  const workflows = new WorkflowRegistry().register(
    parseWorkflow(
      `id: program\nname: Program\nstart: s\nnodes:\n  s: { type: start }\n  end: ${node}\nedges: [{ from: s, to: end }]`,
    ),
  );
  const orchestrator = new Orchestrator({
    humanInput: new PausingHumanInput(),
    stores,
    agents: new AgentRegistry(),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
  });
  const program = new ProgramService(orchestrator);
  if (outcome === "cancelled") {
    const { request, runId } = await program.submit({ title: "Request", body: "Task" });
    await orchestrator.cancel(runId, "operator cancelled");
    const updated = await program.settle(await orchestrator.getState(runId));
    expect(updated?.status).toBe(expected);
    expect(updated).toEqual(await stores.requests.get(request.id));
  } else {
    const result = await program.submitAndRun({ title: "Request", body: "Task" });
    expect(result.request.status).toBe(expected);
    expect(result.request).toEqual(await stores.requests.get(result.request.id));
  }
});

/** A promise and what resolves it. */
function opened(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => (resolve = done));
  return { promise, resolve };
}

/** A program that asks a question, then ends at `after`; `custom:hold` waits for `held`. */
function asking(after: string, held?: Promise<void>) {
  const stores = memoryStores();
  const workflows = new WorkflowRegistry().register(
    parseWorkflow(
      `id: program\nname: Program\nstart: s\nnodes:\n  s: { type: start }\n  ask: { type: gate, question: "Continue?", options: [yes, no] }\n  after: ${after}\n  done: { type: end, outcome: success }\nedges: [{ from: s, to: ask }, { from: ask, to: after }, { from: after, to: done }]`,
    ),
  );
  const orchestrator = new Orchestrator({
    humanInput: new PausingHumanInput(),
    stores,
    agents: new AgentRegistry(),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
  });
  const entered = opened();
  orchestrator.executors.register({
    type: "custom:hold",
    async execute() {
      entered.resolve();
      await held;
      return completed({});
    },
  });
  const program = new ProgramService(orchestrator);
  const told: string[] = [];
  program.onSettled = (request) => told.push(request.status);
  return { stores, orchestrator, program, told, entered: entered.promise };
}

it.each([
  ["completed", "{ type: end, outcome: success }"],
  ["failed", "{ type: end, outcome: failure }"],
  ["failed", '{ type: agent, agent: missing, prompt: "work" }'],
  ["cancelled", "{ type: custom:hold }"],
])(
  "settles a Request as %s when a plain orchestrator resume ends its run at %s, and tells its listener once (#2808)",
  async (expected, after) => {
    const held = opened();
    const { stores, orchestrator, program, told, entered } = asking(after, held.promise);
    const { request, state } = await program.submitAndRun({ title: "Request", body: "Task" });
    expect(request.status).toBe("decomposing");
    expect(told).toEqual([]);
    // The daemon answers and resumes with the orchestrator itself, not with `ProgramService.resume`.
    const [pending] = await orchestrator.pendingInputs(state.run.id);
    await orchestrator.answer(pending!.id, "yes", state.run.id);
    const resumed = orchestrator.resume(state.run.id);
    if (expected === "cancelled") {
      // Cancelled while the resume drives it.
      await entered;
      await orchestrator.cancel(state.run.id, "operator cancelled");
      held.resolve();
    }
    await resumed;
    expect((await stores.requests.get(request.id))?.status).toBe(expected);
    expect(told).toEqual([expected]);
    // Settling it again, as a caller that drove the run itself does, changes nothing and tells nobody again.
    await program.settle(await orchestrator.getState(state.run.id));
    expect(told).toEqual([expected]);
  },
);

it("tells the listener once when two settlements of one Request overlap (#2808)", async () => {
  const { stores, orchestrator, program, told } = asking("{ type: end, outcome: success }");
  const { request, state } = await program.submitAndRun({ title: "Request", body: "Task" });
  const [pending] = await orchestrator.pendingInputs(state.run.id);
  await orchestrator.answer(pending!.id, "yes", state.run.id);
  // Drive it with nobody to settle it, then settle it twice at once while the first read is held.
  orchestrator.requestRunFinished = undefined;
  const ended = await orchestrator.resume(state.run.id);
  expect((await stores.requests.get(request.id))?.status).toBe("decomposing");
  const read = stores.requests.get.bind(stores.requests);
  const reading = opened(),
    answer = opened();
  let reads = 0;
  stores.requests.get = async (id) => {
    if (++reads === 1) {
      reading.resolve();
      await answer.promise;
    }
    return read(id);
  };
  const first = program.settle(ended);
  await reading.promise;
  const second = program.settle(ended);
  answer.resolve();
  const [one, two] = await Promise.all([first, second]);
  expect([one?.status, two?.status]).toEqual(["completed", "completed"]);
  expect(told).toEqual(["completed"]);
});
