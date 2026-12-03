/**
 * A workflow's usage hold (#1179) through a run: a session reports its login's usage limits as it
 * opens (as Codex's rate-limit notification does), the agent keeps them, and the next agent step
 * of a workflow with `usageLimits.holdBelowPercentLeft` is held while a window has less left. The
 * run parks on the question, and the step starts on the person's "start" or stops, without a
 * retry, on "stop". A window that has reset, or a workflow without the setting, holds nothing.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type AgentUsageLimits, type OpenSessionOptions } from "@orca/agents";
import { FakeClock, parseOrcaConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orca/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orca/engine";
import { memoryStores } from "@orca/store";

const NOW = Date.parse("2026-12-03T10:00:00.000Z");

const workflow = (hold: string, second = 'prompt: "second"') => `
id: held
name: Held
${hold}
start: s
nodes:
  s: { type: start }
  first:
    type: agent
    agent: { role: coder }
    prompt: "first"
    completion: { maxAttempts: 3 }
  second:
    type: agent
    agent: { role: coder }
    ${second}
    completion: { maxAttempts: 3 }
  e: { type: end }
edges: [{ from: s, to: first }, { from: first, to: second }, { from: second, to: e }]
`;

const limits = (usedPercent: number, resetsAt = "2026-12-03T12:00:00.000Z"): AgentUsageLimits => ({
  observedAt: "2026-12-03T10:00:00.000Z",
  plan: "pro",
  windows: [
    { name: "5-hour window", usedPercent, windowDurationMins: 300, resetsAt },
    { name: "weekly window", usedPercent: 30, windowDurationMins: 10_080, resetsAt: null },
  ],
});

function setup(hold: string, report: AgentUsageLimits, pausing = true, second?: string) {
  const config = parseOrcaConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow(hold, second)));
  const prompts: string[] = [];
  const agents = AgentRegistry.fromConfig(config);
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    agents,
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(NOW),
    ...(pausing ? { humanInput: new PausingHumanInput() } : {}),
    sessionFactory: async (o: OpenSessionOptions) => {
      // The login's limits, reported as the session opens.
      o.onUsageLimits?.(report);
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: `sess_${prompts.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async (input) => {
          prompts.push(typeof input === "string" ? input.split("\n")[0]! : "");
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, prompts, agents };
}

const HOLD = "usageLimits: { holdBelowPercentLeft: 20 }";

describe("a workflow's usage hold (#1179)", () => {
  it("keeps the limits a session reports as the agent's", async () => {
    const { orchestrator, agents } = setup("", limits(42));
    await orchestrator.startAndRun({ workflowId: "held" });
    expect(agents.health.get("codex").usageLimits).toEqual(limits(42));
  });

  it("holds the next step while a window is below the threshold, and starts it on the person's say", async () => {
    const { orchestrator, prompts } = setup(HOLD, limits(88));
    const { run } = await orchestrator.startAndRun({ workflowId: "held" });
    // The first step ran (no limits were known yet); the second is held before its prompt.
    expect(run.status).toBe("paused");
    expect(prompts).toEqual(["first"]);
    const state = await orchestrator.getState(run.id);
    const [request] = Object.values(state.humanInputs).filter((h) => h.answer === undefined);
    expect(request).toMatchObject({ kind: "decision", options: [{ id: "start" }, { id: "stop", destructive: true }] });
    expect(request!.question).toBe(
      "Agent codex's 5-hour window has 12% left, resetting at 2026-12-03T12:00:00.000Z. " +
        "This workflow holds a step while a window has less than 20% left. Start the step now?",
    );
    expect(request!.context).toMatchObject({ usageHold: { agentId: "codex", holdBelowPercentLeft: 20 } });
    await orchestrator.answer(request!.id, "start", run.id);
    const resumed = await orchestrator.resume(run.id);
    expect(resumed.run.status, JSON.stringify(resumed.run.error)).toBe("completed");
    expect(prompts).toEqual(["first", "second"]);
  });

  it("stops the step on 'stop', with no retry", async () => {
    const { orchestrator, prompts } = setup(HOLD, limits(95));
    const { run } = await orchestrator.startAndRun({ workflowId: "held" });
    const state = await orchestrator.getState(run.id);
    const [request] = Object.values(state.humanInputs).filter((h) => h.answer === undefined);
    await orchestrator.answer(request!.id, "stop", run.id);
    const resumed = await orchestrator.resume(run.id);
    expect(resumed.run.status).toBe("failed");
    expect(prompts).toEqual(["first"]);
    const attempts = Object.values(resumed.steps).filter((s) => s.nodeId === "second");
    expect(attempts.at(-1)).toMatchObject({ status: "failed", error: { code: "CANCELLED" } });
    // the stopped attempt is the last one: nothing retried it
    expect(attempts.filter((s) => s.status === "failed")).toHaveLength(1);
  });

  it("holds a code review step too, before its session opens", async () => {
    const { orchestrator, prompts } = setup(HOLD, limits(90), true, "review: { target: uncommitted-changes }");
    const { run } = await orchestrator.startAndRun({ workflowId: "held" });
    expect(run.status).toBe("paused");
    expect(prompts).toEqual(["first"]);
    const state = await orchestrator.getState(run.id);
    const pending = Object.values(state.humanInputs).filter((h) => h.answer === undefined);
    expect(pending).toHaveLength(1);
    expect(pending[0]!.context).toHaveProperty("usageHold");
  });

  it.each([
    ["the windows have enough left", HOLD, limits(70)],
    ["the low window has already reset", HOLD, limits(95, "2026-12-03T09:00:00.000Z")],
    ["the workflow sets no hold", "", limits(99)],
  ])("holds nothing when %s", async (_what, hold, report) => {
    const { orchestrator, prompts } = setup(hold, report);
    const { run } = await orchestrator.startAndRun({ workflowId: "held" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(prompts).toEqual(["first", "second"]);
  });
});
