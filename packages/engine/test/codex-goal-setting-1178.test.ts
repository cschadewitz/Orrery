/**
 * The step setting for Codex goals (#1178, experimental): an agent step of a `codex-app-server`
 * agent opens its session with goals on only when the step sets `goal: true`, whatever the agent's
 * roles. Goals are a session flag, so a pooled session serves only steps with the same setting.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions } from "@orca/agents";
import { parseOrcaConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orca/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orca/engine";
import { memoryStores } from "@orca/store";

const workflow = `
id: goals
name: Goals
start: s
nodes:
  s: { type: start }
  build: { type: agent, agent: builder, prompt: "build it" }
  plan: { type: agent, agent: { role: orchestrator }, prompt: "plan it" }
  lead: { type: agent, agent: lead, prompt: "lead it" }
  leadOn: { type: agent, agent: lead, prompt: "lead it", goal: true }
  quiet: { type: agent, agent: builder, prompt: "quietly", goal: false }
  again: { type: agent, agent: builder, prompt: "build more" }
  e: { type: end }
edges:
  - { from: s, to: build }
  - { from: build, to: plan }
  - { from: plan, to: lead }
  - { from: lead, to: leadOn }
  - { from: leadOn, to: quiet }
  - { from: quiet, to: again }
  - { from: again, to: e }
`;

function setup() {
  const codex = { command: "codex", driver: "codex-app-server", sessionMode: "per-run" };
  const config = parseOrcaConfig({
    agents: [
      { id: "builder", ...codex, roles: ["coder"] },
      { id: "planner", ...codex, roles: ["orchestrator"] },
      { id: "lead", ...codex, roles: ["coordinator", "coder"] },
    ],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow));
  const opened: { agent: string; goals: boolean }[] = [];
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => {
      opened.push({ agent: o.agent.id, goals: o.goals === true });
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: `sess_${opened.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async () => ({ stopReason: "end_turn" as const, durationMs: 1 }),
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, opened };
}

describe("the Codex goal setting (#1178)", () => {
  it("is off unless the step sets goal: true, and a pooled session serves only its own setting", async () => {
    const { orchestrator, opened } = setup();
    const { run } = await orchestrator.startAndRun({ workflowId: "goals" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(opened).toEqual([
      // no setting: off
      { agent: "builder", goals: false },
      { agent: "planner", goals: false },
      { agent: "lead", goals: false },
      // opted in: the pooled goals-off session does not serve it
      { agent: "lead", goals: true },
      // goal: false and the next step without a setting share the pooled builder session
    ]);
  });
});
