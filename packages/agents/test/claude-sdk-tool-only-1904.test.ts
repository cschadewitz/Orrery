/**
 * Tool-only sessions on the Claude Agent SDK route (#1904): Claude Code with no tools of its own and
 * Orrery's in-process servers as its only ones. `claude` here is the SDK stand-in
 * (fixtures/claude-sdk-stand-in.mjs), so no account and no model are involved.
 */
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, silentLogger } from "@orrery/core";
import {
  CLAUDE_SDK_BUILTIN_TOOLS,
  CLAUDE_SDK_DENIALS,
  claudeSdkPermissionBridge,
  claudeSdkToolOnlyBreach,
  claudeSdkToolOnlyText,
  openClaudeSdkSession,
  toolOnlyRefusal,
  TOOL_ONLY_UNAVAILABLE,
  type AgentSession,
  type ClaudeSdkSessionOptions,
  type LocalMcpServer,
} from "../src/index.js";

const STAND_IN = fileURLToPath(new URL("./fixtures/claude-sdk-stand-in.mjs", import.meta.url));
const SERVER = "orrery-coordinator";
const LIST_RUNS = `mcp__${SERVER}__list_runs`;

let dir: string;
let claude: string;
let log: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-claude-sdk-tool-only-")));
  claude = join(dir, "claude");
  log = join(dir, "log.jsonl");
  await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${STAND_IN}" "$@"\n`);
  await chmod(claude, 0o755);
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close()));
  await rm(dir, { recursive: true, force: true });
});

/** The coordinator's gateway as a transport hands it over: one read tool, answered here. */
function gateway() {
  const calls: { tool: string; args: unknown; turnId?: string }[] = [];
  const server: LocalMcpServer = {
    name: SERVER,
    serverInfo: { name: SERVER, version: "0.1.0" },
    instructions: "These are the only tools you have.",
    tools: [{ name: "list_runs", description: "Lists runs.", inputSchema: { type: "object", properties: {} } }],
    async call(tool, args, _signal, context) {
      calls.push({ tool, args, ...(context?.turnId ? { turnId: context.turnId } : {}) });
      return { content: [{ type: "text", text: JSON.stringify({ items: [{ id: "run-1" }] }) }] };
    },
  };
  return { server, calls };
}

async function open(env: Record<string, string> = {}, extra: Partial<ClaudeSdkSessionOptions> = {}) {
  const { server, calls } = gateway();
  const session = await openClaudeSdkSession({
    agent: { id: "coord", cancelGraceMs: 2_000, permissions: { default: "deny", rules: [] } },
    hostId: "local",
    cwd: dir,
    preflight: { executable: claude, env: { PATH: process.env.PATH ?? "", STAND_IN_LOG: log, ...env } },
    toolOnly: { servers: [server] },
    askPermission: async () => undefined,
    startupTimeoutMs: 10_000,
    exitGraceMs: 2_000,
    logger: silentLogger,
    ...extra,
  });
  sessions.push(session);
  return { session, calls };
}

const lines = async () =>
  (await readFile(log, "utf8").catch(() => ""))
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l) as Record<string, unknown>);

function said(session: AgentSession): () => string {
  let text = "";
  session.onUpdate((e) => {
    if (e.summary.kind === "agent_message_chunk") text += e.summary.text;
  });
  return () => text;
}

describe.runIf(process.platform !== "win32")("a tool-only Claude Agent SDK session (#1904)", () => {
  it("starts Claude Code with no built-in tools, settings files, plugins or other servers, and says so", async () => {
    const { session } = await open(
      {},
      // Asked for settings files: a tool-only session reads none whatever the agent says.
      { agent: { id: "coord", cancelGraceMs: 2_000, claudeCode: { settingSources: ["user", "project"] } } },
    );
    expect(session.ownTools).toBe("none");
    const start = (await lines()).find((l) => l.argv)!;
    const argv = start.argv as string[];
    expect(argv).toEqual(expect.arrayContaining(["--tools=", "--setting-sources=", "--strict-mcp-config"]));
    const disallowed = argv.find((a) => a.startsWith("--disallowedTools="))!.slice("--disallowedTools=".length);
    for (const tool of ["Bash", "Edit", "Read", "Write", "Glob", "Grep", "WebFetch", "Agent", "Skill"])
      expect(disallowed.split(",")).toContain(tool);
    expect(
      argv.some((a) => a.startsWith("--plugin-dir") || a.startsWith("--mcp-config") || a.startsWith("--agents")),
    ).toBe(false);
    // The gateway is an in-process server: Claude Code is told its name, and nothing to reach it with.
    const init = (await lines()).find(
      (l) => (l.in as { request?: { subtype?: string } })?.request?.subtype === "initialize",
    )!;
    expect((init.in as { request: { sdkMcpServers?: unknown } }).request.sdkMcpServers).toEqual([SERVER]);
    expect(Object.keys(start.env as Record<string, string>).filter((k) => /ORRERY|TOKEN|CREDENTIAL/i.test(k))).toEqual(
      [],
    );
  });

  it("serves the gateway's tools in a live turn, and refuses every native tool request", async () => {
    // A policy that allows everything: only the session's tool-only gate stands between Claude and a native tool.
    const { session, calls } = await open(
      { STAND_IN_INIT_SDK: "1" },
      { agent: { id: "coord", cancelGraceMs: 2_000, permissions: { default: "allow", rules: [] } } },
    );
    const text = said(session);
    const served = await session.prompt(`mcpcall ${JSON.stringify({ server: SERVER, name: "list_runs" })}`);
    expect(served.stopReason).toBe("end_turn");
    expect(calls).toEqual([expect.objectContaining({ tool: "list_runs", turnId: expect.any(String) })]);
    expect(text()).toContain("run-1");

    // Claude asks for Read, Bash, Grep and TodoWrite: Orrery denies each before it runs.
    const before = text().length;
    await session.prompt(`tools ${join(dir, "x")}`);
    expect(JSON.parse(text().slice(before))).toEqual({
      read: "denied",
      bash: "denied",
      grep: "denied",
      todo: "denied",
    });
    // An edit Claude Code asks about is denied the same way.
    const after = text().length;
    await session.prompt(`call ${JSON.stringify({ name: "Edit", input: { file_path: join(dir, "x") }, asks: true })}`);
    expect(JSON.parse(text().slice(after))).toMatchObject({ ran: "denied" });
    expect(calls).toHaveLength(1);
  });

  it("stops the session when a turn reports a tool, server or plugin beyond its own", async () => {
    for (const env of [
      { STAND_IN_INIT_TOOLS: JSON.stringify([LIST_RUNS, "Bash"]) },
      {
        STAND_IN_INIT_TOOLS: JSON.stringify([LIST_RUNS]),
        STAND_IN_INIT_MCP: JSON.stringify([{ name: "claude.ai Drive" }]),
      },
      { STAND_IN_INIT_TOOLS: "[]", STAND_IN_INIT_PLUGINS: JSON.stringify([{ name: "p", path: "/p" }]) },
    ]) {
      const { session, calls } = await open(env);
      await expect(session.prompt("hello")).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
        details: { reason: "tool-only-breached" },
      });
      await session.closed;
      expect(calls).toEqual([]);
    }
  });

  it("never sends a person's message as a slash command", async () => {
    const { session } = await open();
    await session.prompt("/init now");
    const sent = (await lines())
      .map((l) => l.in as { type?: string; message?: { content?: { text?: string }[] } } | undefined)
      .find((m) => m?.type === "user");
    expect(sent!.message!.content![0]!.text).toBe("The person's message:\n/init now");
  });

  it("refuses, before Claude Code starts, anything that would give it a tool of its own", async () => {
    const host = { id: "local" } as never;
    for (const extra of [
      { orreryRead: true, host },
      { subagents: [{ role: "r", agentId: "a", description: "d", prompt: "p", permissions: undefined }] },
      { outputSchema: { type: "object" } },
      { fileCheckpoints: true },
      { mcpServers: [{ name: "fs", command: "x", args: [], env: {} }], host },
    ] as Partial<ClaudeSdkSessionOptions>[]) {
      await expect(open({}, extra)).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      expect((await lines()).filter((l) => l.argv)).toEqual([]);
    }
  });
});

describe("tool-only on the Claude Agent SDK route, unit (#1904)", () => {
  it("the permission bridge denies every tool but the session's own, in the hook and at Claude's ask", async () => {
    const bridge = claudeSdkPermissionBridge({
      agent: { id: "coord", permissions: { default: "allow", rules: [] } },
      sessionId: "s",
      cwd: "/tmp",
      liveTurn: () => ({ id: "t", signal: new AbortController().signal }),
      parentOf: () => undefined,
      onAskFailed: () => undefined,
      orreryTools: new Set([LIST_RUNS]),
      toolOnly: new Set([LIST_RUNS]),
      logger: silentLogger,
    });
    const hook = (tool_name: string) =>
      bridge.preToolUse(
        {
          hook_event_name: "PreToolUse",
          tool_name,
          tool_input: { command: "echo hi", file_path: "/tmp/x" },
          tool_use_id: `u-${tool_name}`,
          session_id: "s",
          transcript_path: "",
          cwd: "/tmp",
        } as never,
        `u-${tool_name}`,
        { signal: new AbortController().signal },
      );
    // Even with a policy that allows everything, no native tool runs.
    for (const tool of ["Bash", "Edit", "Read", "Write", "TodoWrite", "AskUserQuestion", "WebFetch"])
      expect(await hook(tool)).toMatchObject({
        hookSpecificOutput: { permissionDecision: "deny", permissionDecisionReason: CLAUDE_SDK_DENIALS.toolOnly },
      });
    expect(await hook(LIST_RUNS)).toEqual({});
    for (const tool of ["Bash", "Edit", "Read"])
      expect(
        await bridge.canUseTool(tool, { command: "x" }, {
          signal: new AbortController().signal,
          toolUseID: `a-${tool}`,
        } as never),
      ).toMatchObject({ behavior: "deny", message: CLAUDE_SDK_DENIALS.toolOnly });
    expect(
      await bridge.canUseTool(LIST_RUNS, {}, { signal: new AbortController().signal, toolUseID: "a-ok" } as never),
    ).toMatchObject({ behavior: "allow" });
  });

  it("reads a turn's init: only the session's tools and servers, no plugins", () => {
    const allowed = new Set([LIST_RUNS]);
    expect(
      claudeSdkToolOnlyBreach({ tools: [LIST_RUNS], mcp_servers: [{ name: SERVER }], plugins: [] }, allowed, [SERVER]),
    ).toEqual([]);
    expect(claudeSdkToolOnlyBreach({ tools: [LIST_RUNS, "Bash"] }, allowed, [SERVER])).toEqual(["tool Bash"]);
    expect(claudeSdkToolOnlyBreach({}, allowed, [SERVER])).toEqual(["its tools were not reported"]);
    expect(claudeSdkToolOnlyBreach({ tools: [], mcp_servers: [{ name: "x" }] }, allowed, [SERVER])).toEqual([
      "MCP server x",
    ]);
    expect(CLAUDE_SDK_BUILTIN_TOOLS).toEqual(expect.arrayContaining(["Bash", "Edit", "Read", "Write"]));
    expect(claudeSdkToolOnlyText("  /compact")).toBe("The person's message:\n  /compact");
    expect(claudeSdkToolOnlyText("what is running?")).toBe("what is running?");
  });

  it("the Claude Agent SDK route qualifies only with both settings on and on this machine", () => {
    const agent = AgentSpecSchema.parse({ id: "sdk", command: "claude", driver: "claude-agent-sdk" });
    expect(toolOnlyRefusal(agent, { coordinator: true, claudeSdk: true, local: true })).toBeUndefined();
    for (const conditions of [
      {},
      { coordinator: true, claudeSdk: false, local: true },
      { coordinator: false, claudeSdk: true, local: true },
      { coordinator: true, claudeSdk: true, local: false },
    ])
      expect(toolOnlyRefusal(agent, conditions)).toMatchObject({
        code: "NOT_SUPPORTED",
        details: { reason: TOOL_ONLY_UNAVAILABLE, route: "claude-agent-sdk" },
      });
    // Every other route refuses whatever is on.
    for (const raw of [
      { id: "a", command: "x" },
      { id: "c", command: "codex", driver: "codex-app-server" },
    ])
      expect(
        toolOnlyRefusal(AgentSpecSchema.parse(raw), { coordinator: true, claudeSdk: true, local: true }),
      ).toMatchObject({
        details: { reason: TOOL_ONLY_UNAVAILABLE },
      });
  });
});
