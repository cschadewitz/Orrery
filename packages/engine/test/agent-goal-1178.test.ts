/**
 * An agent's own goal through a run (#1178): each step's turns carry the step's task, and the
 * engine asks the session to clear the goal it set once the step ends, before the session is
 * released, whether the step completed or failed; a session without goals is asked nothing.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions, type PromptOptions } from "@orca/agents";
import { FakeClock, parseOrcaConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orca/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orca/engine";
import { memoryStores } from "@orca/store";

const twoSteps = `
id: two
name: Two
start: s
nodes:
  s: { type: start }
  fix:
    type: agent
    agent: { role: coder }
    prompt: "Fix the parser"
  docs:
    type: agent
    agent: { role: coder }
    prompt: "Write the docs"
  e: { type: end }
edges: [{ from: s, to: fix }, { from: fix, to: docs }, { from: docs, to: e }]
`;

function setup(opts: { goals: boolean; failClear?: boolean; failTurn?: boolean }) {
  const config = parseOrcaConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(twoSteps));
  const log: string[] = [];
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse("2026-12-03T10:00:00.000Z")),
    sessionFactory: async (o: OpenSessionOptions) => {
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: "sess",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async (_input, options?: PromptOptions) => {
          log.push(`prompt ${options?.turn?.task}`);
          if (opts.failTurn) throw new Error("turn failed");
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        ...(opts.goals
          ? {
              clearGoal: async () => {
                log.push("clear");
                if (opts.failClear) throw new Error("goal/clear failed");
              },
            }
          : {}),
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {
          log.push("close");
          close();
        },
      };
      return session;
    },
  });
  return { orchestrator, log };
}

describe("an agent's goal follows the step (#1178)", () => {
  it("clears the goal once each step ends, after its turns", async () => {
    const { orchestrator, log } = setup({ goals: true });
    const { run } = await orchestrator.startAndRun({ workflowId: "two" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(log.filter((l) => l !== "close")).toEqual([
      "prompt Fix the parser",
      "clear",
      "prompt Write the docs",
      "clear",
    ]);
  });

  it("clears it when the step fails too, and a failed clear does not fail the step", async () => {
    const failed = setup({ goals: true, failTurn: true });
    const { run } = await failed.orchestrator.startAndRun({ workflowId: "two" });
    expect(run.status).toBe("failed");
    expect(failed.log).toContain("clear");
    const clearFails = setup({ goals: true, failClear: true });
    const second = await clearFails.orchestrator.startAndRun({ workflowId: "two" });
    expect(second.run.status, JSON.stringify(second.run.error)).toBe("completed");
  });

  it("asks a session without goals nothing", async () => {
    const { orchestrator, log } = setup({ goals: false });
    const { run } = await orchestrator.startAndRun({ workflowId: "two" });
    expect(run.status).toBe("completed");
    expect(log).not.toContain("clear");
  });
});
