/**
 * A step's hard caps (#1138): `limits` on an agent node fold into the agent's `claudeCode` caps
 * (the lower one holds) and reach the session, which gets a process of its own for the step; a
 * step for an agent that cannot enforce them is refused before anything starts; a cap hit fails
 * the step with `AGENT_CAP_REACHED` and is not retried.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { OrreryError, parseOrreryConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const workflow = (limits: string) => `
id: capped
name: Capped
version: "1"
start: s
nodes:
  s: { type: start }
  before: { type: agent, agent: { role: coder }, prompt: "prepare" }
  work:
    type: agent
    agent: { role: coder }
    prompt: "work"
    maxAttempts: 3
    ${limits}
  after: { type: agent, agent: { role: coder }, prompt: "verify" }
  e: { type: end }
edges: [{ from: s, to: before }, { from: before, to: work }, { from: work, to: after }, { from: after, to: e }]
`;

function setup(opts: {
  limits: string;
  driver?: "claude-agent-sdk";
  claudeCode?: { maxTurns?: number; maxBudgetUsd?: number };
  capHit?: boolean;
}) {
  const config = parseOrreryConfig({
    hosts: [{ id: "local", type: "local" }],
    agents: [
      {
        id: "claude",
        ...(opts.driver ? { driver: opts.driver } : { command: "unused" }),
        roles: ["coder"],
        sessionMode: "per-run",
        ...(opts.claudeCode ? { claudeCode: opts.claudeCode } : {}),
      },
    ],
  });
  const opened: OpenSessionOptions[] = [];
  const shut: number[] = [];
  const prompts: string[] = [];
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents: AgentRegistry.fromConfig(config),
    workflows: new WorkflowRegistry().register(parseWorkflow(workflow(opts.limits))),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => {
      opened.push(o);
      const n = opened.length;
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      return {
        id: `sess_${n}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async (input) => {
          const text = typeof input === "string" ? input : JSON.stringify(input);
          prompts.push(text);
          if (opts.capHit && text.startsWith("work"))
            throw new OrreryError("AGENT_CAP_REACHED", "agent claude: Claude reached the turn cap (2 turns)", {
              agentId: "claude",
              reason: "turn-cap",
              maxTurns: 2,
              turns: 2,
            });
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {
          shut.push(n);
          close();
        },
      } satisfies AgentSession;
    },
  });
  return { orchestrator, opened, shut, prompts };
}

describe("step caps (#1138)", () => {
  it("folds the step's limits into the agent's caps, the lower winning, in a session of the step's own", async () => {
    const made = setup({
      limits: "limits: { maxTurns: 2, maxBudgetUsd: 5 }",
      driver: "claude-agent-sdk",
      claudeCode: { maxTurns: 40, maxBudgetUsd: 1 },
    });
    const { run } = await made.orchestrator.startAndRun({ workflowId: "capped" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    // before (pooled, the agent's caps), work (its own, folded caps), after (pooled again).
    expect(made.opened.map((o) => o.agent.claudeCode)).toEqual([
      { maxTurns: 40, maxBudgetUsd: 1 },
      { maxTurns: 2, maxBudgetUsd: 1 },
      { maxTurns: 40, maxBudgetUsd: 1 },
    ]);
    // The capped step's session closed with it.
    expect(made.shut).toContain(2);
  });

  it("takes the step's caps alone where the agent sets none", async () => {
    const made = setup({ limits: "limits: { maxBudgetUsd: 0.5 }", driver: "claude-agent-sdk" });
    const { run } = await made.orchestrator.startAndRun({ workflowId: "capped" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(made.opened[1]!.agent.claudeCode).toEqual({ maxBudgetUsd: 0.5 });
  });

  it("refuses a capped step for an agent that cannot enforce caps, before it starts", async () => {
    const made = setup({ limits: "limits: { maxTurns: 2 }" });
    const { run } = await made.orchestrator.startAndRun({ workflowId: "capped" });
    expect(run.status).toBe("failed");
    expect(run.error).toMatchObject({ code: "CONFIG_INVALID", details: { nodeId: "work", reason: "unsupported" } });
    // Only the step before it opened a session; the capped step sent no prompt.
    expect(made.opened).toHaveLength(1);
    expect(made.prompts).toEqual([expect.stringMatching(/^prepare/)]);
  });

  it("fails the step with the cap reason and does not retry it", async () => {
    const made = setup({ limits: "limits: { maxTurns: 2 }", driver: "claude-agent-sdk", capHit: true });
    const { run } = await made.orchestrator.startAndRun({ workflowId: "capped" });
    expect(run.status).toBe("failed");
    expect(run.error).toMatchObject({ code: "AGENT_CAP_REACHED", details: { reason: "turn-cap", maxTurns: 2 } });
    expect(made.prompts.filter((p) => p.startsWith("work"))).toHaveLength(1);
  });
});
