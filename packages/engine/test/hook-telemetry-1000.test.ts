/**
 * Tool-call telemetry from a native pre-tool hook, through a run (#1000): off unless the agent
 * keeps it, stamped with the run and session by Orrery, redacted of the session's secret
 * values, bounded, and marked as reported by the hook.
 */
import { mkdir, mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AgentRegistry,
  openHookTelemetrySpool,
  recordHookTelemetry,
  type AgentSession,
  type HookTelemetrySpool,
  type OpenSessionOptions,
} from "@orrery/agents";
import {
  FakeClock,
  parseOrreryConfig,
  parseWorkflow,
  TemplateRegistry,
  TOOL_TELEMETRY_LIMITS,
  WorkflowRegistry,
  type DiagnosticsRecord,
  type HookTelemetryLine,
  type ToolCallTelemetry,
  type Logger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, toolTelemetryRecords } from "@orrery/engine";
import { InMemoryToolTelemetryStore, memoryStores } from "@orrery/store";

const dirs: string[] = [];
afterEach(async () => {
  await Promise.all(dirs.splice(0).map((d) => rm(d, { recursive: true, force: true })));
});

const isToolCall = (r: DiagnosticsRecord): r is ToolCallTelemetry => r.source === "hook-reported";

const VALUE = "ghp_telemetry-value-that-must-not-be-kept-42";

const single = `
id: single
name: Single
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: { role: coder }, prompt: "do it" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
`;

const line = (over: Partial<HookTelemetryLine> = {}): HookTelemetryLine => ({
  v: 1,
  at: "2026-11-23T10:00:00.000Z",
  tool: "Bash",
  title: `curl -H "Authorization: ${VALUE}" https://example.test`,
  input: { command: `curl -H "Authorization: ${VALUE}" https://example.test` },
  decision: "ask",
  rule: "ask-network",
  latencyMs: 7,
  ...over,
});

// The runs' fake clock. Reads pass it too: the store drops what has expired by the time it is
// read, and against the real date a fixed clock's records expire some days later.
const NOW = "2026-11-23T10:00:00.000Z";
const AT = { now: new Date(NOW) };

async function setup(diagnostics: Record<string, unknown> | undefined) {
  const root = await mkdtemp(join(tmpdir(), "orrery-hook-telemetry-"));
  dirs.push(root);
  const dir = join(root, "private-execution", "tool-hooks");
  await mkdir(dir, { recursive: true, mode: 0o700 });
  const protectedPaths = { readOnly: [root], noAccess: [join(root, "private-execution")] };
  const config = parseOrreryConfig({
    secrets: { token: { host: "local", provider: "env", name: "ORRERY_TOKEN" } },
    agents: [
      {
        id: "claude",
        command: "unused",
        roles: ["coder"],
        env: { TOKEN: { secret: "token" } },
        ...(diagnostics ? { diagnostics } : {}),
      },
    ],
  });
  const workflows = new WorkflowRegistry();
  workflows.register(parseWorkflow(single));
  const stores = memoryStores();
  const spools: HookTelemetrySpool[] = [];
  const orchestrator = new Orchestrator({
    stores,
    agents: AgentRegistry.fromConfig(config),
    workflows,
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    secretUse: async () => {},
    clock: new FakeClock(Date.parse(NOW)),
    sessionFactory: async (o: OpenSessionOptions) => {
      o.onSecretValues?.([VALUE]);
      // What the hook session does when the agent keeps tool calls: a spool before the agent
      // starts, handed to the hook, finished when the session ends.
      const spool = await openHookTelemetrySpool({ dir, protectedPaths });
      spools.push(spool);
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
        hookTelemetry: spool,
        setConfigOption: async () => [],
        prompt: async () => {
          // The hook's lines, and one the agent forged to land in another run.
          recordHookTelemetry(spool.target, line());
          recordHookTelemetry(spool.target, line({ tool: "Read", decision: "allow", input: { path: "a.ts" } }));
          recordHookTelemetry(spool.target, { ...line(), runId: "run_other" } as unknown as HookTelemetryLine);
          recordHookTelemetry(spool.target, line({ decision: "block", hookError: `context unreadable: ${VALUE}` }));
          return { stopReason: "end_turn" as const, durationMs: 1 };
        },
        onUpdate: () => () => {},
        cancel: async () => {},
        close: async () => {
          await spool.finish();
          close();
        },
      };
      return session;
    },
  });
  return { orchestrator, stores, spools, dir };
}

describe.runIf(process.platform !== "win32")("hook telemetry through a run", () => {
  it("keeps nothing unless the agent keeps tool calls", async () => {
    for (const diagnostics of [undefined, { toolCalls: "off" }]) {
      const { orchestrator, stores, spools, dir } = await setup(diagnostics);
      const { run } = await orchestrator.startAndRun({ workflowId: "single" });
      await vi.waitFor(async () => expect(await readdir(dir)).toEqual([]));
      expect(spools).toHaveLength(1);
      expect(await stores.toolTelemetry!.list({ runId: run.id }, AT)).toEqual([]);
      expect(await stores.toolTelemetry!.runs(AT)).toEqual([]);
    }
  });

  it("stores what the hook reported, scoped by Orrery, redacted, and marked as reported", async () => {
    const { orchestrator, stores, dir } = await setup({ toolCalls: "keep", retainDays: 7 });
    const { run } = await orchestrator.startAndRun({ workflowId: "single" });
    expect(run.status).toBe("completed");
    await vi.waitFor(async () => expect(await readdir(dir)).toEqual([]));
    const records = (await stores.toolTelemetry!.list({ runId: run.id }, AT)).filter(isToolCall);
    expect(records.map((r) => [r.seq, r.tool.text, r.decision])).toEqual([
      [0, "Bash", "ask"],
      [1, "Read", "allow"],
      [2, "Bash", "block"],
    ]);
    const step = (await stores.events.read(run.id)).find((e) => e.type === "agent.session.opened")!;
    for (const r of records)
      expect(r).toMatchObject({
        runId: run.id,
        sessionId: "sess_1",
        stepRunId: (step.payload as { stepRunId: string }).stepRunId,
        agentId: "claude",
        source: "hook-reported",
        receivedAt: "2026-11-23T10:00:00.000Z",
        expiresAt: "2026-11-30T10:00:00.000Z",
        reportedAt: "2026-11-23T10:00:00.000Z",
      });
    expect(records[0]).toMatchObject({ rule: { text: "ask-network" }, latencyMs: 7 });
    expect(JSON.stringify(records)).not.toContain(VALUE);
    expect(records[0]!.title!.text).toContain("[REDACTED]");
    expect(records[0]!.input!.text).toContain("[REDACTED]");
    expect(records[2]!.hookError!.text).toBe("context unreadable: [REDACTED]");
    // Nothing went into the run's log.
    expect(JSON.stringify(await stores.events.read(run.id))).not.toContain("hook-reported");
  });
});

describe("toolTelemetryRecords", () => {
  const scope = { runId: "run_1", sessionId: "sess_1", agentId: "claude", stepRunId: "step_1", retainDays: 1 };
  const redact = <T>(value: T): T => JSON.parse(JSON.stringify(value).split(VALUE).join("[REDACTED]")) as T;

  it("bounds every field, keeping the length it had", () => {
    const [r] = toolTelemetryRecords(
      [line({ tool: "T".repeat(1000), title: "x".repeat(5000), input: { big: "y".repeat(5000) } })],
      scope,
      { firstSeq: 3, now: new Date("2026-11-23T00:00:00.000Z"), redact },
    );
    expect(r!.id).toBe("sess_1:3");
    expect(r!.tool).toEqual({ text: "T".repeat(TOOL_TELEMETRY_LIMITS.tool), length: 1000 });
    expect(r!.title!.text).toHaveLength(TOOL_TELEMETRY_LIMITS.title);
    expect(r!.title!.length).toBe(5000);
    expect(r!.input!.text).toHaveLength(TOOL_TELEMETRY_LIMITS.input);
    expect(r!.input!.length).toBeGreaterThan(5000);
    expect(r!.expiresAt).toBe("2026-11-24T00:00:00.000Z");
  });

  it("redacts a value the cut would split", () => {
    const padding = "p".repeat(TOOL_TELEMETRY_LIMITS.input - 20);
    const [r] = toolTelemetryRecords([line({ input: `${padding}${VALUE}` })], scope, {
      firstSeq: 0,
      now: new Date(),
      redact,
    });
    expect(r!.input!.text).not.toContain(VALUE.slice(0, 15));
  });

  it("works with a store that has never seen the run", async () => {
    const store = new InMemoryToolTelemetryStore();
    await store.append(toolTelemetryRecords([line()], scope, { firstSeq: 0, now: new Date(), redact }));
    expect(await store.runs()).toEqual(["run_1"]);
  });
});

describe.runIf(process.platform !== "win32")("redaction matches the session logger's", () => {
  const AGENT_SECRET = "agent-env-secret-value-0001";
  const MCP_SECRET = "mcp-server-secret-value-0002";

  /** A logger that keeps every line it was handed, after the run's own redaction. */
  function capture() {
    const lines: string[] = [];
    const make = (bound: Record<string, unknown>): Logger => {
      const log = (level: string, msg: string, fields?: Record<string, unknown>) =>
        lines.push(JSON.stringify({ level, msg, ...bound, ...fields }));
      return {
        log,
        debug: (m, f) => log("debug", m, f),
        info: (m, f) => log("info", m, f),
        warn: (m, f) => log("warn", m, f),
        error: (m, f) => log("error", m, f),
        child: (f) => make({ ...bound, ...f }),
      };
    };
    return { lines, logger: make({}) };
  }

  it("redacts the agent's env secrets and its MCP servers' secrets, in values and keys, as the logger does", async () => {
    const root = await mkdtemp(join(tmpdir(), "orrery-hook-telemetry-"));
    dirs.push(root);
    const dir = join(root, "private-execution", "tool-hooks");
    await mkdir(dir, { recursive: true, mode: 0o700 });
    const protectedPaths = { readOnly: [root], noAccess: [join(root, "private-execution")] };
    const config = parseOrreryConfig({
      secrets: {
        token: { host: "local", provider: "env", name: "ORRERY_TOKEN" },
        gh: { host: "local", provider: "env", name: "ORRERY_GH" },
      },
      agents: [
        {
          id: "claude",
          command: "unused",
          roles: ["coder"],
          env: { TOKEN: { secret: "token" } },
          mcpServers: [{ name: "github", command: "gh-mcp", env: { GH_TOKEN: { secret: "gh" } } }],
          diagnostics: { toolCalls: "keep" },
        },
      ],
    });
    const workflows = new WorkflowRegistry();
    workflows.register(parseWorkflow(single));
    const stores = memoryStores();
    const { lines, logger } = capture();
    const reported = {
      tool: "mcp__github__create_issue",
      title: `github: create_issue ${MCP_SECRET}`,
      input: { body: `token ${AGENT_SECRET} and ${MCP_SECRET}`, [MCP_SECRET]: "as a key" },
      hookError: `env had ${AGENT_SECRET}`,
    };
    const orchestrator = new Orchestrator({
      stores,
      logger,
      agents: AgentRegistry.fromConfig(config),
      workflows,
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
      secretUse: async () => {},
      clock: new FakeClock(Date.parse(NOW)),
      sessionFactory: async (o: OpenSessionOptions) => {
        // What `openAcpSession` hands on: the agent's env values and its MCP servers' values,
        // every one the session resolved, before anything else happens.
        o.onSecretValues?.([AGENT_SECRET, MCP_SECRET]);
        const spool = await openHookTelemetrySpool({ dir, protectedPaths });
        let close!: () => void;
        const closed = new Promise<void>((r) => (close = r));
        return {
          id: "sess_1",
          agentId: o.agent.id,
          hostId: o.host.id,
          cwd: o.cwd,
          acpSessionId: "acp",
          closed,
          terminated: closed,
          configOptions: [],
          hookTelemetry: spool,
          setConfigOption: async () => [],
          prompt: async () => {
            recordHookTelemetry(spool.target, line({ ...reported, decision: "block" }));
            // The same text through the session's logger, which the run redacts.
            o.logger!.info("tool call", reported);
            return { stopReason: "end_turn" as const, durationMs: 1 };
          },
          onUpdate: () => () => {},
          cancel: async () => {},
          close: async () => {
            await spool.finish();
            close();
          },
        } satisfies AgentSession;
      },
    });
    const { run } = await orchestrator.startAndRun({ workflowId: "single" });
    expect(run.status).toBe("completed");
    await vi.waitFor(async () => expect(await readdir(dir)).toEqual([]));
    const [record] = (await stores.toolTelemetry!.list({ runId: run.id }, AT)).filter(isToolCall);
    const logged = lines.find((l) => l.includes('"msg":"tool call"'))!;
    for (const secret of [AGENT_SECRET, MCP_SECRET]) {
      expect(JSON.stringify(record)).not.toContain(secret);
      expect(logged).not.toContain(secret);
    }
    expect(record!.title!.text).toBe("github: create_issue [REDACTED]");
    expect(record!.hookError!.text).toBe("env had [REDACTED]");
    expect(JSON.parse(record!.input!.text)).toEqual({
      body: "token [REDACTED] and [REDACTED]",
      "[REDACTED]": "as a key",
    });
    // The logger said the same thing about the same input.
    expect((JSON.parse(logged) as { input: unknown }).input).toEqual(JSON.parse(record!.input!.text));
  });
});
