/**
 * A typed step result for a driver that takes the schema only when the agent starts (#1137, the
 * Claude Agent SDK route): the step's schema reaches the session factory, and the step gets a
 * session of its own, opened with it and closed with the step, even under `sessionMode: per-run`.
 * Steps without `output` open without a schema.
 */
import { describe, expect, it } from "vitest";
import { AgentRegistry, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { FakeClock, parseOrreryConfig, parseWorkflow, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const workflow = `
id: typed-own-session
name: Typed own session
start: s
nodes:
  s: { type: start }
  first:
    type: agent
    agent: { role: coder }
    prompt: "look"
  verdict:
    type: agent
    agent: { role: coder }
    prompt: "judge it"
    output:
      schema:
        type: object
        properties: { approve: { type: boolean } }
        required: [approve]
        additionalProperties: false
  last:
    type: agent
    agent: { role: coder }
    prompt: "approve={{ inputs.verdict.data.approve }}"
    inputs: [{ name: verdict }]
  e: { type: end }
edges: [{ from: s, to: first }, { from: first, to: verdict }, { from: verdict, to: last }, { from: last, to: e }]
`;

describe("a typed step result on a driver that takes the schema at start (#1137)", () => {
  it("opens the typed step's own session with its schema, and the other steps' sessions without one", async () => {
    const config = parseOrreryConfig({
      agents: [{ id: "claude", command: "unused", roles: ["coder"], sessionMode: "per-run" }],
    });
    const workflows = new WorkflowRegistry();
    workflows.register(parseWorkflow(workflow));
    const opened: { schema: Record<string, unknown> | undefined; prompts: string[]; closed: boolean }[] = [];
    const orchestrator = new Orchestrator({
      stores: memoryStores(),
      agents: AgentRegistry.fromConfig(config),
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      clock: new FakeClock(Date.parse("2026-12-03T05:00:00.000Z")),
      sessionFactory: async (o: OpenSessionOptions) => {
        const record = { schema: o.outputSchema, prompts: [] as string[], closed: false };
        opened.push(record);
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
          // Like the Claude Agent SDK session: typed only when opened with a schema.
          ...(o.outputSchema ? { structuredOutput: true } : {}),
          setConfigOption: async () => [],
          prompt: async (input, options) => {
            record.prompts.push(typeof input === "string" ? input : JSON.stringify(input));
            return {
              stopReason: "end_turn" as const,
              durationMs: 1,
              ...(options?.outputSchema ? { finalAnswer: '{"approve":true}' } : {}),
            };
          },
          onUpdate: () => () => {},
          cancel: async () => {},
          close: async () => {
            record.closed = true;
            close();
          },
        };
        return session;
      },
    });
    const { run } = await orchestrator.startAndRun({ workflowId: "typed-own-session" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    // As for a step with a secret (#363), the idle pooled session is retired first, so it never
    // holds the slot the typed step needs; the step after it opens the run's session again.
    expect(opened.map((o) => o.schema === undefined)).toEqual([true, false, true]);
    expect(opened[0]!.prompts).toHaveLength(1);
    expect(opened[0]!.closed).toBe(true);
    // The typed step's own session: opened with its schema, one prompt, closed with the step.
    expect(opened[1]!.schema).toMatchObject({ type: "object", required: ["approve"] });
    expect(opened[1]!.prompts).toHaveLength(1);
    expect(opened[1]!.closed).toBe(true);
    expect(opened[2]!.prompts[0]).toContain("approve=true");
  });
});
