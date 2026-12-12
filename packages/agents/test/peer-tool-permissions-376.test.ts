/**
 * Orrery's peer tools at the agent's own permission gates (#376), as its memory tools are
 * (memory-tool-permissions-1398): the node's collaboration grant stands in for the policy's default,
 * so neither Claude Code's ask nor the pre-tool hook puts a call to a person because of the default.
 * A rule that matches still decides, and only a tool the session was offered, on Orrery's
 * `orrery-peers`, named exactly, is treated so.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  checkClaudePreTool,
  offeredMemoryToolAsk,
  offeredOrreryPeerTools,
  ORRERY_PEERS_SERVER,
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

describe("offeredOrreryPeerTools", () => {
  it("names the peer tools on Orrery's peer server, and nothing else", () => {
    expect(
      offeredOrreryPeerTools([
        server("orrery-peers", ["peers_list", "inbox_read", "something_else"]),
        server("other", ["peer_send"]),
      ]),
    ).toEqual(["peers_list", "inbox_read"]);
    expect(offeredOrreryPeerTools(undefined)).toEqual([]);
  });
});

describe("offeredMemoryToolAsk for the peer server", () => {
  const ask = (toolCall: Record<string, unknown>) =>
    ({ toolCall: { toolCallId: "t", ...toolCall } }) as Pick<acp.RequestPermissionRequest, "toolCall">;
  const meta = (toolName: string) => ({ _meta: { claudeCode: { toolName } } });

  it("is the offered peer tool, titled and named as the Claude ACP adapter names it", () => {
    const toolCall = { kind: "other", title: "orrery-peers: inbox_read", ...meta("mcp__orrery-peers__inbox_read") };
    expect(offeredMemoryToolAsk(ask(toolCall), new Set(["inbox_read"]), ORRERY_PEERS_SERVER)).toEqual({
      tool: "inbox_read",
      title: "orrery-peers: inbox_read",
    });
    // Nothing offered (the session was not served `orrery-peers`): not Orrery's tool.
    expect(offeredMemoryToolAsk(ask(toolCall), new Set(), ORRERY_PEERS_SERVER)).toBeUndefined();
    // The memory server's set never matches a peer tool.
    expect(offeredMemoryToolAsk(ask(toolCall), new Set(["inbox_read"]))).toBeUndefined();
  });
});

describe("the pre-tool hook and the peer tools", () => {
  let root: string;
  beforeEach(async () => {
    root = await mkdtemp(join(tmpdir(), "orrery-peer-hook-"));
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
  const call = (toolName: string) => ({ toolName, toolInput: {}, cwd: root });

  it("allows an offered peer tool under the default policy; anything else is decided as any MCP tool", async () => {
    const offered = context({ peerTools: ["peers_list"] });
    expect(await checkClaudePreTool(offered, call("mcp__orrery-peers__peers_list"))).toMatchObject({
      decision: "allow",
      toolCall: { title: "orrery-peers: peers_list", kind: "other" },
    });
    expect((await checkClaudePreTool(offered, call("mcp__orrery-peers__peer_send"))).decision).toBe("ask");
    expect((await checkClaudePreTool(context(), call("mcp__orrery-peers__peers_list"))).decision).toBe("ask");
    expect((await checkClaudePreTool(offered, call("mcp__other__peers_list"))).decision).toBe("ask");
  });

  it("refuses it by a rule that denies it, and asks by a rule that asks", async () => {
    for (const decision of ["deny", "ask"] as const)
      expect(
        await checkClaudePreTool(
          context({
            peerTools: ["peers_list"],
            permissions: {
              default: "allow",
              rules: [{ match: { kind: "other", titlePattern: "^orrery-peers: peers_list$" }, decision }],
            },
          }),
          call("mcp__orrery-peers__peers_list"),
        ),
      ).toMatchObject({ decision, reason: "policy" });
  });

  it("reads the offered peer tools from its context, and only Orrery's peer tools", () => {
    const base = { version: 1, agentId: "a", permissions: { rules: [] }, permissionFiles: [], workspaceCwd: root };
    expect(parseClaudeHookContext({ ...base, peerTools: ["peers_list", "inbox_ack"] }).peerTools).toEqual([
      "peers_list",
      "inbox_ack",
    ]);
    expect(parseClaudeHookContext(base).peerTools).toBeUndefined();
    expect(() => parseClaudeHookContext({ ...base, peerTools: ["memory_search"] })).toThrow(/peer tools/);
  });
});
