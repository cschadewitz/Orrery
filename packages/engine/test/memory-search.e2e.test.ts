/**
 * Orrery's `memory_search` tool (#1398): offered to a step's session only while a search source is
 * set (project memory on), never to a delegated worker, scoped to the run like its brief, and
 * bounded. The relay that serves it is tested in the agents package (mcp-relay-local-1398).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  memorySessionPlace,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
} from "@orrery/core";
import { memoryStores } from "@orrery/store";
import {
  daemonOwnerPeople,
  LocalWorkspaceProvider,
  MEMORY_SEARCH_SERVER,
  MEMORY_SEARCH_TOOL,
  MemoryService,
  memorySearchServer,
  Orchestrator,
  type MemoryToolsSource,
} from "../src/index.js";

const WORKSPACE = "6f1c2a3b-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const OWNER = "local-owner";
const owner = { principalId: OWNER };

const services: MemoryService[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "project-memory"));
afterEach(() => {
  for (const service of services.splice(0)) service.close();
  vi.unstubAllEnvs();
});

function fixture() {
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" }));
  registry.addAgent(AgentSpecSchema.parse({ id: "local-a", command: "unused" }));
  registry.addAgent(
    AgentSpecSchema.parse({
      id: "remote-a",
      type: "orrery-daemon",
      profile: "box-a",
      workflow: "remote-task",
      command: "unused",
    }),
  );
  const workflows = new WorkflowRegistry();
  for (const id of ["local-a", "remote-a"])
    workflows.register(
      parseWorkflow(`
id: to-${id}
name: to-${id}
start: work
nodes:
  work: { type: agent, agent: ${id}, prompt: "Go." }
  done: { type: end }
edges: [{ from: work, to: done }]
`),
    );
  const opened: OpenSessionOptions[] = [];
  const orchestrator = new Orchestrator({
    stores: memoryStores(),
    logger: silentLogger,
    agents: registry,
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    sessionFactory: async (o: OpenSessionOptions) => {
      opened.push(o);
      const session: AgentSession = {
        id: `sess_${opened.length}`,
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "acp",
        closed: new Promise<void>(() => {}),
        terminated: Promise.resolve(),
        configOptions: [],
        setConfigOption: async () => [],
        prompt: async () => ({ stopReason: "end_turn" as const, durationMs: 1 }),
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {},
      };
      return session;
    },
  });
  return { orchestrator, opened };
}

describe("memory_search in an agent step", () => {
  it("is offered to a local agent's session while a source is set, scoped to its run, and never to a delegated worker", async () => {
    const { orchestrator, opened } = fixture();
    const search = vi.fn<MemoryToolsSource["search"]>(async (call) => ({
      text: `found for ${call.query}`,
      entries: [],
      omitted: 0,
    }));
    orchestrator.memoryTools = {
      offered: () => ({ search: true, marks: false }),
      search,
      propose: async () => undefined,
    };
    const local = await orchestrator.startAndRun({ workflowId: "to-local-a" });
    expect(local.run.status, JSON.stringify(local.run.error)).toBe("completed");
    await orchestrator.startAndRun({ workflowId: "to-remote-a" });

    const toRemote = opened.find((o) => o.agent.id === "remote-a")!;
    expect(toRemote.localMcpServers).toBeUndefined();
    const servers = opened.find((o) => o.agent.id === "local-a")!.localMcpServers!;
    expect(servers.map((server) => server.name)).toEqual([MEMORY_SEARCH_SERVER]);
    const [server] = servers;
    expect(server!.tools.map((tool) => tool.name)).toEqual([MEMORY_SEARCH_TOOL]);
    const answer = await server!.call(MEMORY_SEARCH_TOOL, { query: "lint", limit: 3 }, new AbortController().signal);
    expect(answer).toEqual({ content: [{ type: "text", text: "found for lint" }] });
    expect(search).toHaveBeenCalledWith(expect.objectContaining({ runId: local.run.id, query: "lint", limit: 3 }));
  });

  it("is not offered with no source, nor where the source does not offer it", async () => {
    const { orchestrator, opened } = fixture();
    await orchestrator.startAndRun({ workflowId: "to-local-a" });
    expect(opened[0]!.localMcpServers).toBeUndefined();
    const offered = vi.fn(() => ({ search: false, marks: false }));
    orchestrator.memoryTools = { offered, search: async () => undefined, propose: async () => undefined };
    await orchestrator.startAndRun({ workflowId: "to-local-a" });
    expect(opened[1]!.localMcpServers).toBeUndefined();
    // A run admitted under no configuration generation has no admitted settings.
    expect(offered).toHaveBeenCalledWith(undefined);
  });

  it("answers that search is off when the source no longer allows it", async () => {
    const server = memorySearchServer(async () => undefined);
    expect(await server.call(MEMORY_SEARCH_TOOL, { query: "x" }, new AbortController().signal)).toEqual({
      content: [{ type: "text", text: "memory search is turned off for this run" }],
      isError: true,
    });
  });

  it("answers a tool error for arguments it does not take, without searching", async () => {
    const search = vi.fn(async () => ({ text: "x", entries: [], omitted: 0 }));
    const server = memorySearchServer(search);
    for (const args of [{}, { query: "" }, { query: "x", limit: 0 }, { query: "x", extra: 1 }, "x"]) {
      const answer = await server.call(MEMORY_SEARCH_TOOL, args, new AbortController().signal);
      expect(answer.isError).toBe(true);
    }
    expect(search).not.toHaveBeenCalled();
  });
});

describe("MemoryService.searchForRun", () => {
  it("finds only what the run may be told: shared entries, and private ones only when allowed", async () => {
    const stores = memoryStores();
    const memory = new MemoryService({
      journal: stores.memory!,
      events: stores.events,
      execution: stores.execution,
      workspace: WORKSPACE,
      people: daemonOwnerPeople(OWNER, [OWNER]),
    });
    services.push(memory);
    const place = { kind: "project" as const, workspace: WORKSPACE };
    await memory.add(owner, { kind: "convention", text: "Deploy on Tuesdays.", place, visibility: "shareable" });
    await memory.add(owner, { kind: "convention", text: "Deploy keys are rotated monthly.", place });
    await memory.add(owner, { kind: "preference", text: "I deploy from my laptop.", place, owner: "user" });
    // A run nobody started works for nobody: shared entries only.
    const at = memorySessionPlace(WORKSPACE);
    const shareable = await memory.searchForRun("run_unknown", at, { query: "deploy" });
    expect(shareable.text).toContain("Deploy on Tuesdays.");
    expect(shareable.text).not.toContain("rotated");
    expect(shareable.text).not.toContain("laptop");
    const withPrivate = await memory.searchForRun("run_unknown", at, { query: "deploy", allowPrivate: true });
    expect(withPrivate.text).toContain("rotated");
    expect(withPrivate.text).not.toContain("laptop");
  });
});
