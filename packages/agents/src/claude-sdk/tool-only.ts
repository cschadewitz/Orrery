/**
 * Tool-only sessions on the Claude Agent SDK route (#1904, C5.1; first used by the coordinator's
 * host session, #1881). This is the first route whose agent can be left with no tools of its own:
 * Claude Code takes the set of built-in tools it starts with as an option. A session opened with
 * `toolOnly` reports `ownTools: "none"` only because each of the following holds:
 *
 * 1. **Launch.** Claude Code starts with `tools: []` (no built-in tools at all), every built-in
 *    tool name in `disallowedTools` as well (a deny rule that also covers calls made inside
 *    Claude Code without a name lookup), no settings files (`settingSources: []`, whatever the
 *    agent's `claudeCode.settingSources` says, so no user or project hooks, commands, skills,
 *    plugins or MCP servers are read), no `plugins`, every plugin Claude Code ships built in
 *    switched off in Orrery's `--settings` layer (`CLAUDE_SDK_TOOL_ONLY_SETTINGS`: those load
 *    whatever the settings sources say), no subagents (`agents`), and only the
 *    session's own servers as MCP (`mcpServers` with `strictMcpConfig`). Everything that would
 *    add a tool is refused before anything starts (`claudeSdkToolOnlyProblem`): Orrery's read and
 *    step tools (#1142), the agent's MCP servers (#1125), role subagents (#1141), a typed result
 *    (#1137, which adds Claude Code's answer tool), file checkpoints, a fork, another machine
 *    (#1130) and a prewarmed spare (#1143, started before the session's tools exist).
 * 2. **Inventory, before any call and each turn.** Claude Code's `system/init` message lists the
 *    tools, MCP servers and plugins the turn runs with. The session's servers answer nothing until
 *    this Claude Code process has reported one that shows exactly its own: every tool among the
 *    session's, every MCP server its own and each of its own present, and an empty plugin list
 *    (`claudeSdkToolOnlyBreach`; a list that is missing or not a list counts against it). That
 *    evidence belongs to the one process: a replaced or restarted Claude Code starts unverified.
 *    A tool, server or plugin beyond the session's own, a malformed report, or a turn that runs
 *    with no report first fails the turn and stops Claude Code.
 * 3. **Each call.** The permission bridge denies every tool but the session's own before
 *    anything else decides it (`toolOnly` in `permission-bridge.ts`), in the `PreToolUse` hook
 *    and in `canUseTool`, so a native tool request (`Bash`, `Edit`, `Read`) is refused even if
 *    one reached the model.
 *
 * The session's own tools are `LocalMcpServer`s (#1398) Orrery answers in this process, served to
 * Claude as in-process SDK MCP servers (`claudeSdkLocalServer`): nothing about them, a credential
 * least of all, is in Claude Code's environment or on its command line. A call is answered only in
 * a live turn, and its signal ends with the request.
 *
 * A prompt that starts with `/` is sent after a short lead-in, so Claude Code never reads a
 * person's message as one of its slash commands.
 */
import { BUILTIN_TOOL_NAMES, type McpSdkServerConfigWithInstance } from "@anthropic-ai/claude-agent-sdk";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { CallToolRequestSchema, ListToolsRequestSchema, type CallToolResult } from "@modelcontextprotocol/sdk/types.js";
import { OrreryError } from "@orrery/core";
import type { LocalMcpServer } from "../mcp-relay.js";
import { checkClaudeSdkMcpServers } from "./mcp-servers.js";

/** What a tool-only session is given: its own tools, and nothing else. */
export interface ClaudeSdkToolOnly {
  /** The only tools the session has, answered in Orrery's process. */
  servers: readonly LocalMcpServer[];
}

/** Every built-in tool Claude Code names, denied by rule in a tool-only session. */
export const CLAUDE_SDK_BUILTIN_TOOLS: readonly string[] = [...BUILTIN_TOOL_NAMES];

/** Claude's name for tool `tool` of in-process server `server`. */
export function claudeSdkMcpToolName(server: string, tool: string): string {
  return `mcp__${server}__${tool}`;
}

/** Claude's names for every tool of `servers`: the only tools a tool-only session may use. */
export function claudeSdkToolOnlyNames(servers: readonly LocalMcpServer[]): Set<string> {
  return new Set(servers.flatMap((s) => s.tools.map((t) => claudeSdkMcpToolName(s.name, t.name))));
}

/** What a tool-only session was asked for that would give Claude a tool of its own, if anything. */
export interface ClaudeSdkToolOnlyAsked {
  orreryRead: boolean;
  /** The agent's relayed MCP servers. */
  mcpServers: number;
  subagents: number;
  outputSchema: boolean;
  fileCheckpoints: boolean;
  fork: boolean;
  remote: boolean;
}

/** Why a tool-only session cannot be opened as asked, or undefined. Checked before anything starts. */
export function claudeSdkToolOnlyProblem(
  agentId: string,
  toolOnly: ClaudeSdkToolOnly,
  asked: ClaudeSdkToolOnlyAsked,
): OrreryError | undefined {
  const refuse = (what: string) =>
    new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agentId} cannot open a session with no tools of its own on the Claude Agent SDK route: ${what}`,
      { agentId, reason: "tool-only-unavailable" },
    );
  if (asked.remote) return refuse("its Claude Code runs on another machine");
  if (asked.orreryRead) return refuse("claudeCode.read: orrery gives Claude Orrery's read tool");
  if (asked.mcpServers > 0) return refuse("the agent's own MCP servers would be Claude's tools");
  if (asked.subagents > 0) return refuse("role subagents run tools of their own");
  if (asked.outputSchema) return refuse("a typed result adds Claude Code's answer tool");
  if (asked.fileCheckpoints) return refuse("file checkpoints are for Claude Code's edit tools");
  if (asked.fork) return refuse("a fork continues a session that had tools of its own");
  try {
    checkClaudeSdkMcpServers(agentId, toolOnly.servers);
  } catch (error) {
    return error instanceof OrreryError ? error : refuse("a server name cannot be served");
  }
  for (const server of toolOnly.servers)
    for (const tool of server.tools)
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(tool.name))
        return refuse(`server ${server.name} has a tool named "${tool.name}"`);
  return undefined;
}

/**
 * The plugins Claude Code ships built in (`<name>@builtin`, as `claude plugin list` names them).
 * They load with no settings file at all (`settingSources: []`, `--bare` and `--safe-mode` leave
 * them on too): Claude Code 2.1.337 and 2.1.340 report `cc-plugin-agents-md`, `-telemetry`,
 * `-privacy`, `-plugin-authoring` and `-verbs` on every start, 2.1.352 and later add `-flag` and
 * `-flag-gate` (#2401; 2.1.357 and 2.1.358 report the same ones), and the rest are ones those releases carry
 * for other conditions (an organization's managed settings, a mode). The only
 * switch Claude Code offers is per plugin, `enabledPlugins` with the full id set to `false`; an id
 * a release does not carry is ignored. A built-in plugin not named here still shows in the turn's
 * `system/init`, and `claudeSdkToolOnlyBreach` refuses it.
 */
export const CLAUDE_SDK_BUILTIN_PLUGINS: readonly string[] = [
  "agents-md",
  "btw",
  "buddy",
  "claude-test",
  "diff",
  "easel",
  "example-prompts",
  "flag",
  "flag-gate",
  "hipaa-default",
  "keep-awake",
  "mermaid",
  "mods-guide",
  "plan",
  "plugin-authoring",
  "privacy",
  "promos",
  "responsive-mode",
  "sec-default",
  "telemetry",
  "terminal-progress",
  "tips",
  "title-mark",
  "verbs",
  "you-should-know",
].map((name) => `cc-plugin-${name}@builtin`);

/**
 * What a tool-only session adds to Orrery's `--settings` layer: every built-in plugin off. Spread
 * last, so nothing set before it can turn one back on.
 */
export const CLAUDE_SDK_TOOL_ONLY_SETTINGS = {
  enabledPlugins: Object.fromEntries(CLAUDE_SDK_BUILTIN_PLUGINS.map((id) => [id, false])) as Record<string, false>,
};

/**
 * The Claude Code options that leave it with only `servers` as tools. Spread last over everything
 * else the session sets, so nothing it sets earlier can add a tool back.
 */
export function claudeSdkToolOnlyOptions(servers: Record<string, McpSdkServerConfigWithInstance>) {
  return {
    tools: [] as string[],
    disallowedTools: [...CLAUDE_SDK_BUILTIN_TOOLS],
    settingSources: [] as [],
    plugins: [] as [],
    mcpServers: servers,
    strictMcpConfig: true,
  };
}

/** The parts of Claude Code's `system/init` message the check reads. */
export interface ClaudeSdkInitView {
  tools?: unknown;
  mcp_servers?: unknown;
  plugins?: unknown;
}

/**
 * What in a turn's `system/init` fails to show Claude with only `allowed` tools: each tool not among
 * them, each MCP server not among `servers`, each of `servers` it does not report, each plugin, and
 * each of the three lists that is missing or not a list. Empty only on positive evidence that the
 * turn is tool-only.
 */
export function claudeSdkToolOnlyBreach(
  init: ClaudeSdkInitView,
  allowed: ReadonlySet<string>,
  servers: readonly string[],
): string[] {
  const found: string[] = [];
  if (!Array.isArray(init.tools)) found.push("its tools were not reported");
  else for (const t of init.tools) if (typeof t !== "string" || !allowed.has(t)) found.push(`tool ${String(t)}`);
  if (!Array.isArray(init.mcp_servers)) found.push("its MCP servers were not reported");
  else {
    const reported = new Set<string>();
    for (const s of init.mcp_servers) {
      const name = s && typeof s === "object" ? (s as { name?: unknown }).name : undefined;
      if (typeof name !== "string" || !servers.includes(name)) found.push(`MCP server ${String(name)}`);
      else reported.add(name);
    }
    for (const name of servers) if (!reported.has(name)) found.push(`its MCP server ${name} was not reported`);
  }
  if (!Array.isArray(init.plugins)) found.push("its plugins were not reported");
  else
    for (const p of init.plugins) {
      const name = p && typeof p === "object" ? (p as { name?: unknown }).name : undefined;
      found.push(`plugin ${String(name)}`);
    }
  return found.slice(0, 8);
}

/** A prompt's text as a tool-only session sends it: never read as one of Claude Code's slash commands. */
export function claudeSdkToolOnlyText(text: string): string {
  return text.trimStart().startsWith("/") ? `The person's message:\n${text}` : text;
}

/**
 * Claude's view of one `LocalMcpServer`: an in-process SDK server answered in Orrery's process, and
 * only once `verified` says this Claude Code's inventory was shown to be the session's own.
 */
export function claudeSdkLocalServer(
  server: LocalMcpServer,
  liveTurn: () => { id: string } | undefined,
  verified: () => boolean,
): McpSdkServerConfigWithInstance {
  const instance = new McpServer(
    { name: server.serverInfo.name, version: server.serverInfo.version },
    { capabilities: { tools: {} }, ...(server.instructions ? { instructions: server.instructions } : {}) },
  );
  const names = new Set(server.tools.map((t) => t.name));
  const failure = (message: string): CallToolResult => ({ isError: true, content: [{ type: "text", text: message }] });
  instance.server.setRequestHandler(ListToolsRequestSchema, () => ({
    tools: server.tools.map((t) => ({
      name: t.name,
      description: t.description,
      inputSchema: t.inputSchema as { type: "object" },
    })),
  }));
  instance.server.setRequestHandler(CallToolRequestSchema, async (request, extra): Promise<CallToolResult> => {
    const name = request.params.name;
    if (!names.has(name)) return failure(`no tool ${JSON.stringify(name).slice(0, 140)}`);
    if (!verified())
      return failure(
        "Orrery has not verified that this Claude Code session has only these tools; this call was refused.",
      );
    const turn = liveTurn();
    if (!turn) return failure("Orrery answers these tools only during a live turn; this call was refused.");
    const answer = await server.call(name, request.params.arguments ?? {}, extra.signal, { turnId: turn.id });
    return { content: answer.content, ...(answer.isError ? { isError: true } : {}) };
  });
  return { type: "sdk", name: server.name, instance };
}
