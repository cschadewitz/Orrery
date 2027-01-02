/** Request settlement follows the outcome, and returns the exact persisted document. */
import { expect, it } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import { parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, ProgramService } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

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

it("settles a Request whose run a plain orchestrator resume finished, and tells its listener once (#1400)", async () => {
  const stores = memoryStores();
  const workflows = new WorkflowRegistry().register(
    parseWorkflow(
      'id: program\nname: Program\nstart: s\nnodes:\n  s: { type: start }\n  ask: { type: gate, question: "Continue?", options: [yes, no] }\n  done: { type: end, outcome: success }\nedges: [{ from: s, to: ask }, { from: ask, to: done }]',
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
  const told: string[] = [];
  program.onSettled = (request) => told.push(request.status);
  const { request, state } = await program.submitAndRun({ title: "Request", body: "Task" });
  expect(request.status).toBe("decomposing");
  expect(told).toEqual([]);
  // The daemon answers and resumes with the orchestrator itself, not with `ProgramService.resume`.
  const [pending] = await orchestrator.pendingInputs(state.run.id);
  await orchestrator.answer(pending!.id, "yes", state.run.id);
  await orchestrator.resume(state.run.id);
  expect((await stores.requests.get(request.id))?.status).toBe("completed");
  expect(told).toEqual(["completed"]);
  // Settling it again, as a caller that drove the run itself does, changes nothing and tells nobody again.
  await program.settle(await orchestrator.getState(state.run.id));
  expect(told).toEqual(["completed"]);
});
