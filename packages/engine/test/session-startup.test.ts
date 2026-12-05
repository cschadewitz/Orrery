/** Startup bookkeeping retains ownership until the caller or per-run pool takes over. */
import { expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession } from "@orrery/agents";
import {
  AgentSpecSchema,
  OrreryError,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type Logger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";

it.each(
  (["per-step", "per-run"] as const).flatMap((sessionMode) =>
    [false, true].map((closeFails) => ({ sessionMode, closeFails })),
  ),
)(
  "closes a $sessionMode session once when the opened event fails (close fails: $closeFails)",
  async ({ sessionMode, closeFails }) => {
    const stores = memoryStores();
    const failure = new OrreryError("STORE_WRITE", "opened event refused", { marker: "original" });
    const append = stores.events.append.bind(stores.events);
    let refuse = true;
    vi.spyOn(stores.events, "append").mockImplementation(async (event) => {
      if (event.type === "agent.session.opened" && refuse) throw failure;
      return append(event);
    });
    const closes: ReturnType<typeof vi.fn>[] = [];
    const prompts: ReturnType<typeof vi.fn>[] = [];
    const warn = vi.fn();
    const logger: Logger = { ...silentLogger, warn, child: () => logger };
    const orchestrator = new Orchestrator({
      stores,
      logger,
      agents: new AgentRegistry()
        .addHost(new LocalHost({ id: "local", type: "local" }))
        .addAgent(AgentSpecSchema.parse({ id: "fake", command: "unused", sessionMode })),
      workflows: new WorkflowRegistry().register(
        parseWorkflow(`
id: startup
name: startup
start: work
nodes:
  work: { type: agent, agent: fake, prompt: "go" }
  next: { type: agent, agent: fake, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: next }, { from: next, to: done }]
`),
      ),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      sessionFactory: async (opts) => {
        const close = vi.fn(async () => {
          if (closeFails && closes[0] === close) throw new Error("cleanup refused");
        });
        const prompt = vi.fn(async () => ({ stopReason: "end_turn" as const, durationMs: 1 }));
        closes.push(close);
        prompts.push(prompt);
        const session: AgentSession = {
          id: `sess_${closes.length}`,
          agentId: opts.agent.id,
          hostId: opts.host.id,
          cwd: opts.cwd,
          acpSessionId: "acp",
          closed: new Promise(() => {}),
          configOptions: [],
          setConfigOption: async () => [],
          prompt,
          onUpdate: () => () => {},
          cancel: async () => {},
          close,
        };
        return session;
      },
    });
    const opened = vi.fn();
    orchestrator.onAgentSessionOpened(opened);
    const failed = await orchestrator.startAndRun({ workflowId: "startup" });
    expect(failed.run.status).toBe("failed");
    expect(failed.run.error).toEqual(failure.toJSON());
    expect(closes[0]).toHaveBeenCalledTimes(1);
    expect(prompts[0]).not.toHaveBeenCalled();
    expect(opened).not.toHaveBeenCalled();
    if (closeFails)
      expect(warn).toHaveBeenCalledWith("agent session startup cleanup failed", {
        sessionId: "sess_1",
        error: { code: "INTERNAL", message: "cleanup refused" },
      });
    else expect(warn).not.toHaveBeenCalled();
    // A later successful run still uses normal per-step/per-run ownership.
    refuse = false;
    const resumed = await orchestrator.startAndRun({ workflowId: "startup" });
    expect(resumed.run.status).toBe("completed");
    expect(prompts[0]).not.toHaveBeenCalled();
    expect(closes[0]).toHaveBeenCalledTimes(1);
    expect(closes).toHaveLength(sessionMode === "per-run" ? 2 : 3);
    for (const close of closes.slice(1)) expect(close).toHaveBeenCalledTimes(1);
  },
);

it("records what the session factory did about the agent's own memory, and nothing when it did nothing (#1399)", async () => {
  const stores = memoryStores();
  const ownMemory = {
    asked: "off" as const,
    switch: "claude-code-settings" as const,
    sent: "off" as const,
    effect: "unknown" as const,
    acceptanceCoveredAdapter: true,
    agentInfo: { name: "@agentclientprotocol/claude-agent-acp", version: "0.109.1" },
  };
  let n = 0;
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: new AgentRegistry()
      .addHost(new LocalHost({ id: "local", type: "local" }))
      .addAgent(AgentSpecSchema.parse({ id: "fake", command: "unused" })),
    workflows: new WorkflowRegistry().register(
      parseWorkflow(`
id: memory
name: memory
start: work
nodes:
  work: { type: agent, agent: fake, prompt: "go" }
  next: { type: agent, agent: fake, prompt: "again" }
  done: { type: end }
edges: [{ from: work, to: next }, { from: next, to: done }]
`),
    ),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (opts) => ({
      id: `sess_${++n}`,
      agentId: opts.agent.id,
      hostId: opts.host.id,
      cwd: opts.cwd,
      acpSessionId: "acp",
      closed: new Promise(() => {}),
      configOptions: [],
      setConfigOption: async () => [],
      prompt: async () => ({ stopReason: "end_turn" as const, durationMs: 1 }),
      onUpdate: () => () => {},
      cancel: async () => {},
      close: async () => {},
      // The first session's factory set the switch; the second's did nothing (project memory off).
      ...(n === 1 ? { ownMemory } : {}),
    }),
  });
  const result = await orchestrator.startAndRun({ workflowId: "memory" });
  expect(result.run.status).toBe("completed");
  const opened = (await stores.events.read(result.run.id)).filter((e) => e.type === "agent.session.opened");
  expect(opened.map((e) => (e.payload as { ownMemory?: unknown }).ownMemory)).toEqual([ownMemory, undefined]);
});
