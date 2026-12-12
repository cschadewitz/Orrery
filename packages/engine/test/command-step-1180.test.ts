/**
 * A command step through a run (#1180): a step with `command` asks its session to run the
 * command in the agent's sandbox, without a model turn, records `{ exitCode, stdout, stderr }`
 * (redacted) as a JSON artifact the next step reads, fails the step unrun when the command is
 * not allowed, fails it after recording when the command exits non-zero, and refuses a session
 * that cannot run one.
 */
import { describe, expect, it } from "vitest";
import {
  AgentRegistry,
  type AgentSession,
  type CommandOptions,
  type CommandResult,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  FakeClock,
  OrreryError,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  validateWorkflow,
  WorkflowRegistry,
} from "@orrery/core";
import { builtinExecutors, completed, LocalWorkspaceProvider, Orchestrator, type NodeExecutor } from "@orrery/engine";
import { runCommandStep } from "../src/executors/agent-step.js";
import { memoryStores } from "@orrery/store";

const workflow = `
id: cmd
name: Cmd
start: s
nodes:
  s: { type: start }
  test:
    type: agent
    agent: { role: coder }
    command: { run: [pnpm, test] }
  fix:
    type: agent
    agent: { role: coder }
    prompt: "exit={{ inputs.test.data.exitCode }} out={{ inputs.test.data.stdout }}"
    inputs: [{ name: test }]
  e: { type: end }
edges: [{ from: s, to: test }, { from: test, to: fix }, { from: fix, to: e }]
`;

const trustedWorkflow = `
id: trusted
name: Trusted
start: s
nodes:
  s: { type: start }
  t: { type: "custom:trusted-command" }
  e: { type: end }
edges: [{ from: s, to: t }, { from: t, to: e }]
`;

// A synthetic secret value, standing in for one a session of the run read (#336).
const SECRET = "ghp_command-step-synthetic-secret-1180";

function setup(result: CommandResult | undefined, executors = builtinExecutors()) {
  const config = parseOrreryConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(workflow));
  workflows.register(parseWorkflow(trustedWorkflow));
  const stores = memoryStores();
  const commands: { argv: readonly string[]; options: CommandOptions | undefined }[] = [];
  const prompts: string[] = [];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    executors,
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse("2026-12-03T10:00:00.000Z")),
    sessionFactory: async (o: OpenSessionOptions) => {
      o.onSecretValues?.([SECRET]);
      let close!: () => void;
      const closed = new Promise<void>((r) => (close = r));
      const session: AgentSession = {
        id: "sess_1",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed,
        terminated: closed,
        configOptions: [],
        setConfigOption: async () => [],
        ...(result
          ? {
              runCommand: async (argv: readonly string[], options?: CommandOptions) => {
                commands.push({ argv, options });
                return result;
              },
            }
          : {}),
        prompt: async (input) => {
          prompts.push(typeof input === "string" ? input : JSON.stringify(input));
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => close(),
      };
      return session;
    },
  });
  return { orchestrator, stores, commands, prompts };
}

const ran = (exitCode: number, stdout: string, stderr = ""): CommandResult => ({
  outcome: "ran",
  exitCode,
  stdout,
  stderr,
  durationMs: 1,
});

describe("a command step (#1180)", () => {
  it("hands a trusted node's grant to the session for exactly its argv in exactly this run (#1852)", async () => {
    const trustedNode: NodeExecutor = {
      type: "custom:trusted-command",
      async execute(ctx) {
        const outcome = await runCommandStep(ctx, {
          agent: { role: "coder" },
          command: { run: ["pnpm", "test"], kind: "command" },
          completion: { mode: "turn-end", maxFollowUps: 0, maxAttempts: 1 },
          trusted: { source: "feedback-trigger:fb_1@4", confirm: async () => true },
        });
        return completed({ data: { kind: outcome.kind } });
      },
    };
    const executors = builtinExecutors().register(trustedNode);
    const { orchestrator, commands } = setup(ran(0, "ok"), executors);
    const { run } = await orchestrator.startAndRun({ workflowId: "trusted" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    const grant = commands[0]!.options?.trustedStep;
    expect(grant).toMatchObject({ runId: run.id, argv: ["pnpm", "test"], source: "feedback-trigger:fb_1@4" });
    expect(await grant!.confirm()).toBe(true);
  });

  it("runs the command without a prompt and records its output, which the next step reads", async () => {
    const { orchestrator, stores, commands, prompts } = setup(ran(0, "12 passed"));
    const { run } = await orchestrator.startAndRun({ workflowId: "cmd" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    expect(commands).toHaveLength(1);
    expect(commands[0]!.argv).toEqual(["pnpm", "test"]);
    expect(commands[0]!.options?.turn).toMatchObject({ nodeId: "test", deliverables: [] });
    // An ordinary command step carries no trusted grant: the policy alone decides it.
    expect(commands[0]!.options?.trustedStep).toBeUndefined();
    // Only the next step was prompted.
    expect(prompts).toHaveLength(1);
    expect(prompts[0]).toContain("exit=0 out=12 passed");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "test");
    expect(artifact).toMatchObject({
      kind: "command",
      mediaType: "application/json",
      data: { exitCode: 0, stdout: "12 passed", stderr: "" },
    });
  });

  it("stores the output redacted, so no secret value of the run reaches the artifact", async () => {
    const { orchestrator, stores } = setup(ran(0, `token=${SECRET}`, `also ${SECRET}`));
    const { run } = await orchestrator.startAndRun({ workflowId: "cmd" });
    expect(run.status, JSON.stringify(run.error)).toBe("completed");
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "test");
    const body = await stores.artifacts.content(artifact!.id);
    expect(body).toContain("token=");
    expect(body).not.toContain(SECRET);
  });

  it("fails the step after recording the output when the command exits non-zero, and runs it once", async () => {
    const { orchestrator, stores, commands, prompts } = setup(ran(1, "", "2 failed"));
    const { run } = await orchestrator.startAndRun({ workflowId: "cmd" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("COMMAND_FAILED");
    expect(run.error?.message).toMatch(/exited with 1/);
    expect(commands).toHaveLength(1);
    expect(prompts).toHaveLength(0);
    const [artifact] = (await stores.artifacts.list({ runId: run.id })).filter((a) => a.name === "test");
    expect(artifact!.data).toMatchObject({ exitCode: 1, stderr: "2 failed" });
  });

  it("fails the step, recording nothing, when the command was not allowed", async () => {
    const { orchestrator, stores, prompts } = setup({ outcome: "denied", decision: "deny", durationMs: 1 });
    const { run } = await orchestrator.startAndRun({ workflowId: "cmd" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("COMMAND_DENIED");
    expect(run.error?.message).toMatch(/was not allowed \(deny\), so it did not run/);
    expect(prompts).toHaveLength(0);
    expect((await stores.artifacts.list({ runId: run.id })).some((a) => a.name === "test")).toBe(false);
  });

  it("refuses the step when the session cannot run a command", async () => {
    const { orchestrator, prompts } = setup(undefined);
    const { run } = await orchestrator.startAndRun({ workflowId: "cmd" });
    expect(run.status).toBe("failed");
    expect(run.error?.code).toBe("NOT_SUPPORTED");
    expect(run.error?.message).toMatch(/only the codex-app-server driver can/);
    expect(prompts).toHaveLength(0);
  });

  it.each([
    ["confirmed", "cancelled"],
    ["unconfirmed", "cancelled:unconfirmed"],
  ] as const)(
    "records on the stopped step whether the command's stop was %s, without running anything more",
    async (cancel, stopReason) => {
      const config = parseOrreryConfig({ agents: [{ id: "codex", command: "unused", roles: ["coder"] }] });
      const workflows = new WorkflowRegistry();
      workflows.register(parseWorkflow(workflow));
      const stores = memoryStores();
      let started!: () => void;
      const running = new Promise<void>((r) => (started = r));
      let commands = 0;
      const orchestrator = new Orchestrator({
        stores,
        agents: AgentRegistry.fromConfig(config),
        workflows,
        templates: new TemplateRegistry(),
        workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
        sessionFactory: async (o: OpenSessionOptions) => {
          let close!: () => void;
          const closed = new Promise<void>((r) => (close = r));
          const session: AgentSession = {
            id: "sess_1",
            agentId: o.agent.id,
            hostId: o.host.id,
            cwd: o.cwd,
            acpSessionId: "acp",
            closed,
            terminated: closed,
            configOptions: [],
            setConfigOption: async () => [],
            // A scripted command that runs until the step stops it, then reports the stop as the
            // Codex session would: confirmed, or with Codex never saying the command ended.
            runCommand: (_argv, options) => {
              commands++;
              started();
              return new Promise<CommandResult>((_resolve, reject) =>
                options?.signal?.addEventListener("abort", () =>
                  reject(
                    new OrreryError("CANCELLED", "stopped", {
                      cancel,
                      ...(cancel === "unconfirmed" ? { reason: "codex-cancel-unconfirmed" } : {}),
                    }),
                  ),
                ),
              );
            },
            prompt: async () => ({ stopReason: "end_turn" as const, durationMs: 1 }),
            onUpdate: () => () => {},
            cancel: async () => {},
            close: async () => close(),
          };
          return session;
        },
      });
      const runId = await orchestrator.startRun({ workflowId: "cmd" });
      const done = orchestrator.run(runId);
      await running;
      await orchestrator.cancel(runId, "operator");
      const state = await done;
      expect(state.run.status).toBe("cancelled");
      const step = state.stepOrder.map((id) => state.steps[id]!).find((x) => x.nodeId === "test")!;
      expect(step.status).toBe("cancelled");
      // The stopped step's own record says which it was; nothing else had to run to find out.
      const events = await stores.events.read(runId);
      const ended = events.filter((e) => e.type === "agent.turn.completed" && e.payload.stepRunId === step.id);
      expect(ended.map((e) => (e.payload as { stopReason: string }).stopReason)).toEqual([stopReason]);
      expect(commands).toBe(1);
    },
  );

  it("refuses a command step that would send a prompt, read inputs, write files or ask for more", () => {
    const check = (extra: string, command = "{ run: [make] }") =>
      validateWorkflow(
        parseWorkflow(`
id: bad
name: Bad
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { role: coder }, command: ${command}${extra} }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: e }]
`),
      ).errors.map((e) => e.message);
    expect(check("")).toEqual([]);
    expect(check(', prompt: "x"')).toContain(
      "a command step (command) sends no prompt: remove 'template' and 'prompt'",
    );
    expect(check(", inputs: [{ name: x }]")).toContain(
      "a command step (command) sends no prompt, so it takes no inputs",
    );
    expect(check(", produces: [{ kind: report, path: r.md }]")).toContain(
      "a command step (command) records its output; it has no deliverables (produces)",
    );
    expect(check(", output: { schema: { type: object } }")).toContain(
      "a command step (command) records its output; it takes no typed result (output)",
    );
    expect(check(", review: { target: uncommitted-changes }")).toContain(
      "a step is a command step (command) or a code review step (review), not both",
    );
    expect(check(", completion: { mode: artifact-present }")).toContain(
      "a command step (command) needs completion.mode 'turn-end'",
    );
    expect(() => check("", "{ run: [] }")).toThrow();
    expect(() => check("", '{ run: [""] }')).toThrow();
  });
});
