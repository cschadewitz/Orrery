/**
 * Orrery's own memory tools at the agent's permission gates (#1398, #1401): the owner opted in to
 * each before it was offered, so neither Claude Code's permission ask nor Orrery's pre-tool hook
 * puts a call to one to a person because of the policy's default. A rule that denies one still
 * refuses it, and only a tool the session was offered, named exactly, is treated so. The relay
 * that serves the call decides it again (mcp-relay-local-1398); the real Claude Code meets all
 * three in packages/cli/test/claude-memory-acceptance-1396.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  checkClaudePreTool,
  offeredMemoryToolAsk,
  offeredOrreryMemoryTools,
  parseClaudeHookContext,
  type ClaudeHookContext,
  type LocalMcpServer,
} from "@orrery/agents";

const server = (name: string, tools: string[]): LocalMcpServer => ({
  name,
  serverInfo: { name, version: "0" },
  tools: tools.map((tool) => ({ name: tool, description: tool, inputSchema: { type: "object" } })),
  call: async () => ({ content: [] }),
});

describe("offeredOrreryMemoryTools", () => {
  it("names the memory tools on Orrery's memory server, and nothing else", () => {
    expect(
      offeredOrreryMemoryTools([
        server("orrery-memory", ["memory_search", "memory_mark", "something_else"]),
        server("other", ["memory_propose"]),
      ]),
    ).toEqual(["memory_search", "memory_mark"]);
    expect(offeredOrreryMemoryTools(undefined)).toEqual([]);
  });
});

describe("offeredMemoryToolAsk", () => {
  const ask = (toolCall: Record<string, unknown>) =>
    ({ toolCall: { toolCallId: "t", ...toolCall } }) as Pick<acp.RequestPermissionRequest, "toolCall">;
  const offered = new Set(["memory_search"]);
  const meta = (toolName: string) => ({ _meta: { claudeCode: { toolName } } });

  it("is the offered tool, titled and named as the Claude ACP adapter names it", () => {
    expect(
      offeredMemoryToolAsk(
        ask({ kind: "other", title: "orrery-memory: memory_search", ...meta("mcp__orrery-memory__memory_search") }),
        offered,
      ),
    ).toEqual({ tool: "memory_search", title: "orrery-memory: memory_search" });
  });

  it.each([
    [
      "another kind",
      { kind: "execute", title: "orrery-memory: memory_search", ...meta("mcp__orrery-memory__memory_search") },
    ],
    ["no Claude Code name", { kind: "other", title: "orrery-memory: memory_search" }],
    ["another Claude Code name", { kind: "other", title: "orrery-memory: memory_search", ...meta("Bash") }],
    [
      "a tool not offered",
      { kind: "other", title: "orrery-memory: memory_mark", ...meta("mcp__orrery-memory__memory_mark") },
    ],
    ["another server", { kind: "other", title: "memory: memory_search", ...meta("mcp__memory__memory_search") }],
  ])("is not %s", (_what, toolCall) => {
    expect(offeredMemoryToolAsk(ask(toolCall), offered)).toBeUndefined();
  });
});

describe("the pre-tool hook", () => {
  let root: string;
  beforeEach(async () => {
    root = await mkdtemp(join(tmpdir(), "orrery-memory-hook-"));
  });
  afterEach(() => rm(root, { recursive: true, force: true }));

  const context = (extra: Partial<ClaudeHookContext> = {}): ClaudeHookContext => ({
    version: 1,
    agentId: "claude",
    permissions: { rules: [] },
    permissionFiles: [join(root, "orrery.permissions.json")],
    workspaceCwd: root,
    ...extra,
  });
  const call = (toolName: string) => ({ toolName, toolInput: { query: "x" }, cwd: root });

  it("allows an offered memory tool under the default policy, which asks about any other MCP tool", async () => {
    const offered = context({ memoryTools: ["memory_search"] });
    expect(await checkClaudePreTool(offered, call("mcp__orrery-memory__memory_search"))).toMatchObject({
      decision: "allow",
      toolCall: { title: "orrery-memory: memory_search", kind: "other" },
    });
    // Not offered: the same name is decided like any MCP tool.
    expect((await checkClaudePreTool(offered, call("mcp__orrery-memory__memory_mark"))).decision).toBe("ask");
    expect((await checkClaudePreTool(context(), call("mcp__orrery-memory__memory_search"))).decision).toBe("ask");
    expect((await checkClaudePreTool(offered, call("mcp__other__memory_search"))).decision).toBe("ask");
  });

  it("asks about it when a rule that matches it asks, whatever the default", async () => {
    for (const fallback of [undefined, "allow", "deny"] as const)
      expect(
        await checkClaudePreTool(
          context({
            memoryTools: ["memory_search"],
            permissions: {
              ...(fallback ? { default: fallback } : {}),
              rules: [{ match: { kind: "other", titlePattern: "^orrery-memory: memory_search$" }, decision: "ask" }],
            },
          }),
          call("mcp__orrery-memory__memory_search"),
        ),
      ).toMatchObject({ decision: "ask", reason: "policy" });
  });

  it("allows it under an explicit default deny, and refuses it by a rule that denies it", async () => {
    expect(
      (
        await checkClaudePreTool(
          context({ memoryTools: ["memory_search"], permissions: { default: "deny", rules: [] } }),
          call("mcp__orrery-memory__memory_search"),
        )
      ).decision,
    ).toBe("allow");
    expect(
      await checkClaudePreTool(
        context({
          memoryTools: ["memory_search"],
          permissions: {
            rules: [{ match: { kind: "other", titlePattern: "^orrery-memory: memory_search$" }, decision: "deny" }],
          },
        }),
        call("mcp__orrery-memory__memory_search"),
      ),
    ).toMatchObject({ decision: "deny", reason: "policy" });
  });

  it("reads the offered tools from its context, and only Orrery's memory tools", () => {
    const base = { version: 1, agentId: "a", permissions: { rules: [] }, permissionFiles: [], workspaceCwd: root };
    expect(parseClaudeHookContext({ ...base, memoryTools: ["memory_search", "memory_mark"] }).memoryTools).toEqual([
      "memory_search",
      "memory_mark",
    ]);
    expect(parseClaudeHookContext(base).memoryTools).toBeUndefined();
    expect(() => parseClaudeHookContext({ ...base, memoryTools: ["Bash"] })).toThrow(/memory tools/);
    expect(() => parseClaudeHookContext({ ...base, memoryTools: "memory_search" })).toThrow();
  });
});
