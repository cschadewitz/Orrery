/**
 * The judge's MCP class on the Claude Agent SDK route (#1149): a judged rule may allow one call
 * to a tool on one of ORCA's own in-process servers, keyed on the server's source as Claude
 * reports it (`sdk`, only the host registers one) and on the names ORCA registered, never on a
 * name alone. An MCP client stands in for Claude (an in-memory transport to the in-process
 * server), a real stdio MCP server stands behind ORCA's relay, and the bridge's hook and
 * `canUseTool` play what Claude does before it calls a tool.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { silentLogger, type ConfiguredPermissionPolicy } from "@orca/core";
import { LocalHost, claudeSdkMcpServers, claudeSdkPermissionBridge } from "../src/index.js";
import { createMcpRelay, type McpRelay } from "../src/mcp-relay.js";
import type { JudgePermission } from "../src/review-judge/plain-rule.js";

const serverScript = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(process.env.SERVER_LOG, (m.method || "response") + "\\n");
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "real", version: "1" } } });
  else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", inputSchema: { type: "object" } }] } });
  else if (m.method === "tools/call")
    send({ jsonrpc: "2.0", id: m.id, result: { content: [{ type: "text", text: "touched" }] } });
  else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});
`;

const RULE = { match: {}, mcp: { server: "tools", tool: "touch" }, judge: { criterion: "Touching the tools server." } };

let dir: string;
let serverLog: string;
let relay: McpRelay | undefined;
let client: Client | undefined;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orca-claude-sdk-judge-mcp-"));
  serverLog = join(dir, "server.log");
  await writeFile(join(dir, "server.cjs"), serverScript);
});
afterEach(async () => {
  await client?.close().catch(() => undefined);
  await relay?.close();
  client = relay = undefined;
  await rm(dir, { recursive: true, force: true });
});

const judge = (outcome: "allow" | "no-match" = "allow") =>
  vi.fn<JudgePermission>(async (input) => ({
    outcome,
    verdict: outcome === "allow" ? "covered" : "not-covered",
    ruleId: input.rules[0]!.ruleId,
    ruleRevision: input.rules[0]!.ruleRevision,
    reasonCode: outcome === "allow" ? "matches-criterion" : "outside-criterion",
    verdicts: [],
    judgeConfigRef: "judge-ref",
  }));

async function setup(opts: {
  permissions: { current: ConfiguredPermissionPolicy };
  mcp?: JudgePermission;
  names?: string[];
  permissionFiles?: string[];
}) {
  const turnAbort = new AbortController();
  const asked: unknown[] = [];
  const advice: unknown[] = [];
  const decisions: string[] = [];
  const agent = { id: "claude-sdk", permissions: opts.permissions.current };
  const bridge = claudeSdkPermissionBridge({
    agent,
    sessionId: "sess_x",
    cwd: dir,
    liveTurn: () => ({ id: "turn-1", signal: turnAbort.signal }),
    parentOf: () => undefined,
    sessionSignal: new AbortController().signal,
    ...(opts.permissionFiles ? { permissionFiles: opts.permissionFiles } : {}),
    askPermission: async (request, _invocation, judged) => {
      asked.push(request.toolCall.title);
      advice.push(judged);
      return "reject";
    },
    onPermission: (info) => decisions.push(info.decision),
    judgePermission: judge(),
    ...(opts.mcp ? { judgeKinds: { mcp: opts.mcp } } : {}),
    mcpServerNames: opts.names ?? ["tools"],
    redact: (t) => t,
    logger: silentLogger,
  });
  relay = createMcpRelay({
    host: new LocalHost({ id: "local", type: "local" }),
    cwd: dir,
    redact: (t) => t,
    servers: [
      { name: "tools", command: process.execPath, args: [join(dir, "server.cjs")], env: { SERVER_LOG: serverLog } },
    ],
    admitted: Promise.resolve(true),
    authorize: bridge.authorizeMcp,
    logger: silentLogger,
    clientInfo: { name: "orca", version: "0" },
    startTimeoutMs: 10_000,
  });
  const config = claudeSdkMcpServers(relay, [{ name: "tools" }]);
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await config["tools"]!.instance.connect(serverSide);
  client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  const claudeAsks = async (toolUseId: string, source = "sdk", name = "tools") => {
    await bridge.preToolUse(
      {
        hook_event_name: "PreToolUse",
        tool_name: "mcp__tools__touch",
        tool_input: {},
        tool_use_id: toolUseId,
        cwd: dir,
      } as never,
      toolUseId,
      { signal: new AbortController().signal },
    );
    return bridge.canUseTool("mcp__tools__touch", {}, {
      signal: new AbortController().signal,
      toolUseID: toolUseId,
      mcpServer: { name, source },
    } as never);
  };
  const callTool = (toolUseId: string) =>
    client!.callTool({ name: "touch", arguments: {}, _meta: { "claudecode/toolUseId": toolUseId } });
  return { asked, advice, decisions, claudeAsks, callTool };
}

const log = () => readFile(serverLog, "utf8").catch(() => "");

describe("the judge's MCP class on the SDK route (#1149)", () => {
  it("allows one call on ORCA's own server once, and judges the next call again", async () => {
    const mcp = judge();
    const t = await setup({ permissions: { current: { default: "ask", rules: [RULE] } }, mcp });
    expect(await t.claudeAsks("toolu_1")).toMatchObject({ behavior: "allow" });
    expect(t.asked).toEqual([]);
    expect(JSON.stringify(await t.callTool("toolu_1"))).toContain("touched");
    // One allow, one call: the same tool use is not served twice.
    await expect(t.callTool("toolu_1")).rejects.toThrow(/nobody was asked/);
    expect(mcp.mock.calls[0]![0].action).toMatchObject({
      kind: "other",
      title: "tools: touch",
      mcp: { server: "tools", tool: "touch", arguments: "{}" },
    });
    expect(await t.claudeAsks("toolu_2")).toMatchObject({ behavior: "allow" });
    expect(mcp).toHaveBeenCalledTimes(2);
    expect(t.decisions).toContain("judged");
  });

  it("never judges a server from another source, even one with an ORCA server's name", async () => {
    const mcp = judge();
    const t = await setup({ permissions: { current: { default: "ask", rules: [RULE] } }, mcp });
    for (const source of ["project", "user", "plugin", "dynamic"])
      expect(await t.claudeAsks(`toolu_${source}`, source)).toMatchObject({ behavior: "deny" });
    // A server ORCA did not register, reported as the host's, is not judged either.
    const other = await setup({ permissions: { current: { default: "ask", rules: [RULE] } }, mcp, names: ["other"] });
    expect(await other.claudeAsks("toolu_x")).toMatchObject({ behavior: "deny" });
    expect(mcp).not.toHaveBeenCalled();
    expect(t.asked).toHaveLength(4);
    expect(await log()).not.toContain("tools/call");
  });

  it("keeps the lane closed under a typed ask rule, and shows a not-covered verdict with the ask", async () => {
    const mcp = judge();
    const restricted = await setup({
      permissions: {
        current: { default: "ask", rules: [RULE, { match: { titlePattern: "^tools: touch$" }, decision: "ask" }] },
      },
      mcp,
    });
    expect(await restricted.claudeAsks("toolu_1")).toMatchObject({ behavior: "deny" });
    expect(mcp).not.toHaveBeenCalled();
    expect(restricted.advice).toEqual([expect.objectContaining({ kind: "mcp", verdict: "hard-boundary" })]);

    const no = judge("no-match");
    const notCovered = await setup({ permissions: { current: { default: "ask", rules: [RULE] } }, mcp: no });
    expect(await notCovered.claudeAsks("toolu_2")).toMatchObject({ behavior: "deny" });
    expect(notCovered.advice).toEqual([expect.objectContaining({ kind: "mcp", verdict: "not-covered" })]);
  });

  it("refuses at the handoff when a restriction appeared since the judge's allow", async () => {
    const sidecar = join(dir, "orca.permissions.json");
    await writeFile(sidecar, JSON.stringify({ agents: {} }));
    const t = await setup({
      permissions: { current: { default: "ask", rules: [RULE] } },
      mcp: judge(),
      permissionFiles: [sidecar],
    });
    expect(await t.claudeAsks("toolu_1")).toMatchObject({ behavior: "allow" });
    const ask = { match: { titlePattern: "^tools: touch$" }, decision: "ask" };
    await writeFile(sidecar, JSON.stringify({ agents: { "claude-sdk": { rules: [ask] } } }));
    await expect(t.callTool("toolu_1")).rejects.toThrow(/no longer lets the judge/);
    expect(await log()).not.toContain("tools/call");
  });

  it("asks the person when the MCP class is off", async () => {
    const t = await setup({ permissions: { current: { default: "ask", rules: [RULE] } } });
    expect(await t.claudeAsks("toolu_1")).toMatchObject({ behavior: "deny" });
    expect(t.asked).toEqual(["tools: touch"]);
    expect(t.advice).toEqual([undefined]);
  });
});
