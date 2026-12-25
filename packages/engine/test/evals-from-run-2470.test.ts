// An eval case from a run the engine really ran (#2470): its public log is enough, and holds no protected value.
import { describe, expect, it } from "vitest";
import { AgentRegistry } from "@orrery/agents";
import {
  evalCaseFromRun,
  parseEvalSuite,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  validateEvalSuite,
  WorkflowRegistry,
} from "@orrery/core";
import { builtinExecutors, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const TOKEN = "protected-token-2470";
const definition = parseWorkflow(`
id: greet
name: Greet
version: "1"
inputSchema:
  fields:
    name: { type: string, required: true }
    header: { type: string }
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  e: { type: end, outcome: failure }
edges: [{ from: s, to: e }]
`);

describe("a case from an engine run", () => {
  it("names the protected inputs, holds none of their values, and fits the workflow", async () => {
    const workflows = new WorkflowRegistry();
    workflows.register(definition);
    const stores = memoryStores();
    const orchestrator = new Orchestrator({
      stores,
      workflows,
      executors: builtinExecutors(),
      agents: new AgentRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: { name: "fake", provision: async () => ({ hostId: "local", cwd: "/tmp" }) },
      humanInput: new PausingHumanInput(),
      logger: silentLogger,
    });
    const id = await orchestrator.startRun({
      workflowId: "greet",
      vars: { name: "Ada", header: `Bearer ${TOKEN}`, token: TOKEN },
    });
    await orchestrator.run(id);

    const made = evalCaseFromRun({ events: await stores.events.read(id), definition });
    expect(made.case).toMatchObject({ vars: { name: "Ada" }, graders: [{ type: "outcome", expect: "failure" }] });
    expect(made.missing.map((m) => [m.name, m.why])).toEqual([
      ["header", "redacted"],
      ["token", "protected"],
    ]);
    expect(JSON.stringify(made)).not.toContain(TOKEN);
    const suite = parseEvalSuite(`id: s\ntarget: { workflow: greet }\ncases:\n${made.text}`);
    expect(validateEvalSuite(suite, { workflow: () => definition }).errors).toEqual([]);
  });
});
