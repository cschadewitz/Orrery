/**
 * The session factory's options for a Codex app-server session (#1154): each option Orrery's runs
 * give a session reaches the driver, Orrery's own files are bound, and each one the driver does
 * not carry yet is refused rather than dropped.
 */
import { tmpdir } from "node:os";
import { describe, expect, it, vi } from "vitest";
import {
  AgentSpecSchema,
  parseWorkflow,
  silentLogger,
  TemplateRegistry,
  WorkflowRegistry,
  type OrreryError,
} from "@orrery/core";
import {
  AgentRegistry,
  ENV_SECRET_DELIVERY,
  LocalHost,
  type AgentSession,
  type OpenCodexAppServerSessionOptions,
  type OpenSessionOptions,
} from "@orrery/agents";
import { LocalWorkspaceProvider, Orchestrator, type SessionFactory } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { CODEX_FACTORY_THREAD, codexAppServerSessionOptions } from "../src/codex-app-server-factory.js";

const agent = (more: Record<string, unknown> = {}) =>
  AgentSpecSchema.parse({ id: "codex", command: "codex", driver: "codex-app-server", ...more });
const base = (more: Partial<OpenSessionOptions> = {}): OpenSessionOptions => ({
  host: new LocalHost({ id: "local", type: "local" }),
  agent: agent(),
  cwd: "/w",
  ...more,
});
const refusal = (options: OpenSessionOptions) => {
  try {
    codexAppServerSessionOptions(options, "1.2.3");
  } catch (error) {
    return error as OrreryError;
  }
  return expect.unreachable("the options were accepted");
};

describe("the factory's Codex app-server options", () => {
  it("carries every option Orrery's runs give a session, with Orrery's files bound", () => {
    const fns = {
      askPermission: vi.fn(),
      askElicitation: vi.fn(),
      authorizeSecretUse: vi.fn(),
      judgePermission: vi.fn(),
      command: vi.fn(),
      onPermission: vi.fn(),
      onSessionContinuity: vi.fn(),
      onSecretValues: vi.fn(),
      recordFsOperation: vi.fn(),
    };
    const protectedPaths = {
      readOnly: ["/cfg/orrery.yaml", "/cfg/.orrery"],
      noAccess: ["/cfg/keys"],
      agentAreas: ["/cfg/.orrery/work"],
    };
    const options = base({
      env: { A: "1" },
      secrets: { sources: [] } as never,
      authorizeSecretUse: fns.authorizeSecretUse,
      askPermission: fns.askPermission,
      askElicitation: fns.askElicitation,
      permissionFiles: ["/cfg/orrery.permissions.json"],
      protectedPaths,
      judgePermission: fns.judgePermission,
      judgeKinds: { command: fns.command },
      onPermission: fns.onPermission,
      resumeSessionId: "thr_old",
      requireContextRecovery: true,
      onSessionContinuity: fns.onSessionContinuity,
      onSecretValues: fns.onSecretValues,
      // every run supplies it; nothing on this route invokes it (Orrery's read is not admitted, #1173)
      recordFsOperation: fns.recordFsOperation,
      exitGraceMs: 5,
      cancelGraceMs: 6,
      secretDelivery: ENV_SECRET_DELIVERY,
      relayMcpServers: false,
    });
    const mapped = codexAppServerSessionOptions(options, "1.2.3");
    expect(mapped).toEqual({
      host: options.host,
      agent: options.agent,
      cwd: "/w",
      thread: { approvalPolicy: "on-request", sandbox: "workspace-write" },
      orreryVersion: "1.2.3",
      env: { A: "1" },
      secrets: { sources: [] },
      authorizeSecretUse: fns.authorizeSecretUse,
      askPermission: fns.askPermission,
      askElicitation: fns.askElicitation,
      permissionFiles: ["/cfg/orrery.permissions.json"],
      policyProtectedPaths: protectedPaths,
      protectedPaths: ["/cfg/orrery.yaml", "/cfg/.orrery", "/cfg/keys"],
      judgePermission: fns.judgePermission,
      judgeKinds: { command: fns.command },
      onPermission: fns.onPermission,
      orreryTools: {},
      onSecretValues: fns.onSecretValues,
      resumeThreadId: "thr_old",
      requireContextRecovery: true,
      onSessionContinuity: fns.onSessionContinuity,
      exitGraceMs: 5,
      cancelGraceMs: 6,
    });
    expect(CODEX_FACTORY_THREAD).toEqual({ approvalPolicy: "on-request", sandbox: "workspace-write" });
  });

  it("refuses, naming it, each option the driver does not carry yet", () => {
    const cases: [Partial<OpenSessionOptions>, RegExp][] = [
      [{ additionalDirectories: ["/other"] }, /additional directories/],
      [{ secretDelivery: { ...ENV_SECRET_DELIVERY } }, /secret delivery other than environment variables/],
      [{ sessionMeta: {} as never }, /ACP session metadata/],
      [{ admission: Promise.resolve() }, /runtime admission/],
      [{ relayMcpServers: true }, /relayed MCP servers/],
      [{ relayMcpServers: () => true }, /relayed MCP servers/],
      [{ requireEmbeddedContext: () => new Error("x") }, /embedded context/],
      [{ authorizeCapabilityDelivery: vi.fn() }, /capability delivery/],
      [{ judgeKinds: { edit: vi.fn() } }, /judge for edits or MCP calls/],
      [{ judgeKinds: { mcp: vi.fn() } }, /judge for edits or MCP calls/],
      // no ask on this route a person is shown for these (#1187)
      [{ judgeKinds: { outsidePath: vi.fn() } }, /judge for outside paths or plans/],
      [{ judgeKinds: { plan: vi.fn() } }, /judge for outside paths or plans/],
    ];
    for (const [more, why] of cases) {
      const error = refusal(base(more));
      expect(error.code, String(why)).toBe("NOT_SUPPORTED");
      expect(error.message).toMatch(why);
      expect(error.message).toMatch(/Orrery refuses the session rather than run it without; remove driver/);
    }
    // the network judge is carried, alone or with command advice (#1184)
    const network = vi.fn();
    expect(
      codexAppServerSessionOptions(base({ judgePermission: vi.fn(), judgeKinds: { network } }), "1.2.3").judgeKinds,
    ).toEqual({ network });
    // advice on an MCP server's form and on a delegated task is carried (#1187)
    const elicitation = vi.fn();
    const prompt = vi.fn();
    expect(
      codexAppServerSessionOptions(base({ judgePermission: vi.fn(), judgeKinds: { elicitation, prompt } }), "1.2.3")
        .judgeKinds,
    ).toEqual({ elicitation, prompt });
    // an empty list is no directory
    expect(() => codexAppServerSessionOptions(base({ additionalDirectories: [] }), "1.2.3")).not.toThrow();
  });

  it("opens a code review step's session on a read-only thread (#1176)", () => {
    expect(codexAppServerSessionOptions(base({ readOnly: true }), "1.2.3").thread).toEqual({
      approvalPolicy: "on-request",
      sandbox: "read-only",
    });
    expect(codexAppServerSessionOptions(base({ readOnly: false }), "1.2.3").thread).toEqual(CODEX_FACTORY_THREAD);
    // A review session starts no MCP server; an ordinary one keeps the agent's.
    const servers = [{ name: "m", command: "m", args: [], env: { K: { secret: "s" } } }];
    const withServers = agent({ mcpServers: servers });
    expect(
      codexAppServerSessionOptions(base({ agent: withServers, readOnly: true }), "1.2.3").agent.mcpServers,
    ).toEqual([]);
    expect(codexAppServerSessionOptions(base({ agent: withServers }), "1.2.3").agent.mcpServers).toEqual(servers);
    // The shared policy is not changed by a read-only session.
    expect(CODEX_FACTORY_THREAD.sandbox).toBe("workspace-write");
    // A review session gets none of Orrery's own tools, nor their record (#1173).
    const review = codexAppServerSessionOptions(base({ readOnly: true, recordFsOperation: vi.fn() }), "1.2.3");
    expect(review).not.toHaveProperty("orreryTools");
    expect(review).not.toHaveProperty("recordFsOperation");
  });

  it("gives an ordinary session the project memory tools the engine offers, and a code review none (#1815)", () => {
    const local = (name: string, ...tools: string[]) => ({
      name,
      serverInfo: { name, version: "1" },
      tools: tools.map((tool) => ({ name: tool, description: tool, inputSchema: { type: "object" } })),
      call: vi.fn(),
    });
    const localMcpServers = [local("orrery-memory", "memory_search", "other"), local("elsewhere", "memory_search")];
    const mapped = codexAppServerSessionOptions(base({ localMcpServers }), "1.2.3");
    // Only Orrery's own server, and only its memory tools.
    expect(mapped.orreryTools?.memory?.name).toBe("orrery-memory");
    expect(mapped.orreryTools?.memory?.tools.map((tool) => tool.name)).toEqual(["memory_search"]);
    expect(codexAppServerSessionOptions(base({ localMcpServers, readOnly: true }), "1.2.3")).not.toHaveProperty(
      "orreryTools",
    );
    // A server the agent configures under the name keeps it, as on the ACP route.
    const own = agent({ mcpServers: [{ name: "orrery-memory", command: "m", args: [], env: {} }] });
    expect(codexAppServerSessionOptions(base({ localMcpServers, agent: own }), "1.2.3").orreryTools).toEqual({});
  });

  it("reports Codex's usage limits as the agent's, every bucket known so far (#1179)", () => {
    const reported: unknown[] = [];
    const mapped = codexAppServerSessionOptions(
      base({
        onUsageLimits: (l) => reported.push(l),
        clock: { now: () => 0, isoNow: () => "2026-12-03T10:00:00.000Z" },
      }),
      "1.2.3",
    );
    const bucket = (limitId: string | null, usedPercent: number, limitName: string | null = null) => ({
      limitId,
      limitName,
      primary: { usedPercent, windowDurationMins: 300, resetsAt: 1_796_299_200 },
      secondary: limitId === null ? { usedPercent: 10, windowDurationMins: 10_080, resetsAt: null } : null,
      planType: "pro",
      rateLimitReachedType: null,
    });
    mapped.onRateLimits!(bucket(null, 42));
    mapped.onRateLimits!(bucket("gpt-5.5-codex", 70, "GPT-5.5-Codex"));
    mapped.onRateLimits!(bucket(null, 88));
    expect(reported.at(-1)).toEqual({
      observedAt: "2026-12-03T10:00:00.000Z",
      plan: "pro",
      windows: [
        { name: "5-hour window", usedPercent: 88, windowDurationMins: 300, resetsAt: "2026-12-03T12:00:00.000Z" },
        { name: "weekly window", usedPercent: 10, windowDurationMins: 10_080, resetsAt: null },
        {
          name: "GPT-5.5-Codex 5-hour window",
          usedPercent: 70,
          windowDurationMins: 300,
          resetsAt: "2026-12-03T12:00:00.000Z",
        },
      ],
    });
    // What Codex reported no longer holds (a new account or process): the agent has none.
    mapped.onRateLimits!(null);
    expect(reported.at(-1)).toBeNull();
    expect(codexAppServerSessionOptions(base(), "1.2.3")).not.toHaveProperty("onRateLimits");
  });

  it("carries the agent's own MCP servers to the session (#1163)", () => {
    const servers = [{ name: "m", command: "m", args: ["--x"], env: { K: { secret: "s" } } }];
    const mapped = codexAppServerSessionOptions(base({ agent: agent({ mcpServers: servers }) }), "1.2.3");
    expect(mapped.agent.mcpServers).toEqual(servers);
  });

  it("accepts the options the orchestrator opens an ordinary agent session with", async () => {
    let mapped: OpenCodexAppServerSessionOptions | undefined;
    let given: OpenSessionOptions | undefined;
    const factory: SessionFactory = async (o) => {
      given = o;
      // what the factory will do for this driver once the route is enabled
      mapped = codexAppServerSessionOptions(o, "1.2.3");
      const session: AgentSession = {
        id: "sess_1",
        agentId: o.agent.id,
        hostId: o.host.id,
        cwd: o.cwd,
        acpSessionId: "thr_1",
        configOptions: [],
        setConfigOption: async () => [],
        closed: new Promise(() => {}),
        prompt: async () => ({ stopReason: "end_turn", durationMs: 1 }),
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {},
      };
      return session;
    };
    const orchestrator = new Orchestrator({
      stores: memoryStores(),
      agents: new AgentRegistry()
        .addHost(new LocalHost({ id: "local", type: "local" }))
        .addAgent(agent({ hostId: "local" })),
      workflows: new WorkflowRegistry().register(
        parseWorkflow(`
id: contract
name: contract
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: codex, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`),
      ),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(tmpdir()),
      logger: silentLogger,
      sessionFactory: factory,
    });
    const state = await orchestrator.startAndRun({ workflowId: "contract" });
    expect(state.run.status).toBe("completed");
    expect(mapped).toBeDefined();
    // the orchestrator gives every ordinary session Orrery's file-executor record, which this
    // route does not carry: Orrery's step tools are on, its host-side read is not admitted (#1173)
    expect(given!.recordFsOperation).toEqual(expect.any(Function));
    expect(mapped).not.toHaveProperty("recordFsOperation");
    expect(mapped!.orreryTools).toEqual({});
    // the run's redaction and answerer reach the driver
    expect(mapped!.onSecretValues).toEqual(expect.any(Function));
    expect(mapped!.askPermission).toEqual(expect.any(Function));
    // and so does the answerer of the agent's questions (#1170)
    expect(mapped!.askElicitation).toEqual(expect.any(Function));
    expect(mapped!.thread).toEqual({ approvalPolicy: "on-request", sandbox: "workspace-write" });
  });
});
