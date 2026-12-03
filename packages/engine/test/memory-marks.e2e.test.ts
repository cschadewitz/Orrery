/**
 * Marks and proposals (#1401): `memory_mark` leaves an `agent.memory.marked` event on the step,
 * never an entry; `memory_propose` always lands as a proposal. Both are offered only where the
 * owner opted in (`memory.marks`), checked again at each call, bounded per turn, and redacted.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  LocalHost,
  type AgentSession,
  type LocalMcpToolResult,
  type OpenSessionOptions,
} from "@orca/agents";
import {
  AgentSpecSchema,
  memoryEntries,
  memorySessionPlace,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type OrcaEvent,
} from "@orca/core";
import { memoryStores, type Stores } from "@orca/store";
import {
  daemonOwnerPeople,
  LocalWorkspaceProvider,
  MEMORY_MARK_TOOL,
  MEMORY_MARKS_PER_TURN,
  MEMORY_PROPOSALS_PER_TURN,
  MEMORY_PROPOSE_TOOL,
  MemoryService,
  Orchestrator,
  type MemoryToolsSource,
} from "../src/index.js";

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const services: MemoryService[] = [];
beforeEach(() => vi.stubEnv("ORCA_INCUBATING", "project-memory"));
afterEach(() => {
  for (const service of services.splice(0)) service.close();
  vi.unstubAllEnvs();
});

type Call = [tool: string, args: unknown];

/** One agent step whose turn makes `calls` on the memory server, if it was given one. */
function fixture(calls: Call[], secret?: string) {
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
  registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused" }));
  const workflows = new WorkflowRegistry();
  workflows.register(
    parseWorkflow(`
id: marks
name: marks
start: work
nodes:
  work: { type: agent, agent: local-a, prompt: "Go." }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
  );
  const stores = memoryStores();
  const answers: LocalMcpToolResult[] = [];
  const opened: OpenSessionOptions[] = [];
  const orchestrator = new Orchestrator({
    stores,
    logger: silentLogger,
    agents: registry,
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => {
      opened.push(o);
      // A secret the session resolved: the run redacts it from then on.
      if (secret) o.onSecretValues?.([secret]);
      const session: AgentSession = {
        id: "sess_1",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed: new Promise<void>(() => {}),
        terminated: Promise.resolve(),
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async () => {
          const server = o.localMcpServers?.[0];
          if (server)
            for (const [tool, args] of calls)
              answers.push(await server.call(tool, args, new AbortController().signal, { turnId: "turn-1" }));
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {},
      };
      return session;
    },
  });
  return { orchestrator, stores, answers, opened };
}

const marked = async (stores: Stores, runId: string) =>
  (await stores.events.read(runId)).filter(
    (e): e is Extract<OrcaEvent, { type: "agent.memory.marked" }> => e.type === "agent.memory.marked",
  );

const source = (overrides: Partial<MemoryToolsSource> = {}): MemoryToolsSource => ({
  offered: () => ({ search: false, marks: true }),
  search: async () => undefined,
  propose: async () => ({ id: "mem_proposed" }),
  ...overrides,
});

describe("memory_mark", () => {
  it("leaves a redacted mark on the step, and never an entry", async () => {
    const SECRET = "mark-secret-1401";
    const t = fixture([[MEMORY_MARK_TOOL, { label: "lint is slow", line: `token ${SECRET} leaked` }]], SECRET);
    const propose = vi.fn(async () => ({ id: "mem_x" }));
    t.orchestrator.memoryTools = source({ propose });
    const state = await t.orchestrator.startAndRun({ workflowId: "marks" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    expect(t.answers).toEqual([{ content: [{ type: "text", text: "marked" }] }]);
    const [mark] = await marked(t.stores, state.run.id);
    expect(mark!.payload).toEqual({
      stepRunId: expect.any(String),
      sessionId: "sess_1",
      label: "lint is slow",
      line: "token [REDACTED] leaked",
    });
    const step = Object.values(state.steps).find((s) => s.id === mark!.payload.stepRunId);
    expect(step?.nodeId).toBe("work");
    expect(JSON.stringify(await t.stores.events.read(state.run.id))).not.toContain(SECRET);
    // A mark is not a proposal and not an entry.
    expect(propose).not.toHaveBeenCalled();
    expect(memoryEntries(await t.stores.memory!.state(WORKSPACE))).toEqual([]);
  });

  it("refuses past the per-turn bound without failing the turn", async () => {
    const calls: Call[] = Array.from({ length: MEMORY_MARKS_PER_TURN + 2 }, (_, i) => [
      MEMORY_MARK_TOOL,
      { label: `mark ${i}` },
    ]);
    const t = fixture(calls);
    t.orchestrator.memoryTools = source();
    const state = await t.orchestrator.startAndRun({ workflowId: "marks" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    expect(await marked(t.stores, state.run.id)).toHaveLength(MEMORY_MARKS_PER_TURN);
    expect(t.answers.slice(MEMORY_MARKS_PER_TURN)).toEqual([
      { content: [{ type: "text", text: expect.stringMatching(/at most 10 marks per turn/) }], isError: true },
      { content: [{ type: "text", text: expect.stringMatching(/at most 10 marks per turn/) }], isError: true },
    ]);
  });

  it("is not offered without the opt-in, and answers off once it is turned off", async () => {
    const t = fixture([[MEMORY_MARK_TOOL, { label: "x" }]]);
    t.orchestrator.memoryTools = source({ offered: () => ({ search: false, marks: false }) });
    await t.orchestrator.startAndRun({ workflowId: "marks" });
    expect(t.opened[0]!.localMcpServers).toBeUndefined();

    const u = fixture([[MEMORY_MARK_TOOL, { label: "x" }]]);
    // Offered at the open; off by the call.
    let opens = 0;
    u.orchestrator.memoryTools = source({ offered: () => ({ search: false, marks: opens++ === 0 }) });
    const state = await u.orchestrator.startAndRun({ workflowId: "marks" });
    expect(u.answers).toEqual([
      { content: [{ type: "text", text: "marks are turned off for this run" }], isError: true },
    ]);
    expect(await marked(u.stores, state.run.id)).toEqual([]);
  });
});

describe("memory_propose", () => {
  it("passes a redacted note to the source, bounded per turn, and drops a topic holding a secret", async () => {
    const SECRET = "propose-secret-1401";
    const calls: Call[] = [
      [MEMORY_PROPOSE_TOOL, { kind: "lesson", text: `Use ${SECRET} sparingly.`, topic: "secrets" }],
      [MEMORY_PROPOSE_TOOL, { kind: "convention", text: "x", topic: SECRET.replace(/-/g, "") }],
      ...Array.from({ length: MEMORY_PROPOSALS_PER_TURN }, (): Call => [
        MEMORY_PROPOSE_TOOL,
        { kind: "lesson", text: "more" },
      ]),
    ];
    const t = fixture(calls, SECRET);
    const propose = vi.fn<MemoryToolsSource["propose"]>(async () => ({ id: "mem_p" }));
    t.orchestrator.memoryTools = source({ propose });
    const state = await t.orchestrator.startAndRun({ workflowId: "marks" });
    expect(state.run.status, JSON.stringify(state.run.error)).toBe("completed");
    expect(propose).toHaveBeenCalledTimes(MEMORY_PROPOSALS_PER_TURN);
    expect(propose.mock.calls[0]![0]).toMatchObject({
      runId: state.run.id,
      agentId: "local-a",
      note: { kind: "lesson", text: "Use [REDACTED] sparingly.", topic: "secrets" },
    });
    expect(t.answers[0]).toEqual({
      content: [{ type: "text", text: "proposed as mem_p; a person reviews it before any agent is told it" }],
    });
    expect(t.answers.at(-1)).toMatchObject({ isError: true });
    expect(t.answers.at(-1)!.content[0]!.text).toMatch(/at most 3 proposals per turn/);
  });

  it("lands as a proposal in the journal, which no brief reads", async () => {
    const stores = memoryStores();
    const memory = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people: daemonOwnerPeople("owner", ["owner"]),
    });
    services.push(memory);
    const entry = await memory.proposeFromRun("run_1", "local-a", memorySessionPlace(WORKSPACE), {
      kind: "lesson",
      text: "The test suite needs a warm cache.",
    });
    expect(entry).toMatchObject({
      status: "proposed",
      trust: "inferred",
      owner: { kind: "shared" },
      visibility: "private",
      place: { kind: "project", workspace: WORKSPACE },
      sources: [{ kind: "run", ref: "run_1" }],
      origin: { kind: "agent", actor: "local-a", runId: "run_1" },
    });
    // Nor reaches a brief or a search while it waits for a person.
    expect(await memory.briefForRun("run_1", memorySessionPlace(WORKSPACE), { allowPrivate: true })).toBeUndefined();
  });
});
