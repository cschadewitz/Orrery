/**
 * The scripted agent's MCP over ACP (#376): it advertises `mcpCapabilities.acp` when asked, and
 * makes the playbook's tool calls on the servers Orrery declared, with placeholders filled from
 * earlier answers, logging each call and its outcome.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { LocalHost, openAcpSession, type AgentSession, type LocalMcpServer } from "@orrery/agents";
import { scriptedAgentSpec, type PlaybookInput } from "@orrery/testing";

let root: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-scripted-mcp-"));
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((session) => session.close()));
  await rm(root, { recursive: true, force: true });
});

const BOB = "ppt_0000000000000000000000000B";
const MSG = "msg_00000000000000000000000001";

/** A stand-in `orrery-peers` server: answers each tool with fixed JSON and records the calls. */
function peersStub(calls: { tool: string; args: unknown }[]): LocalMcpServer {
  const answers: Record<string, unknown> = {
    peers_list: { peers: [{ id: BOB, label: "bob", receives: true }] },
    peer_send: { message_id: MSG, accepted: true, replayed: false, recipients: 1, expires_at: "2026-12-10T00:00:00Z" },
    inbox_read: { notice: "n", messages: [{ message_id: MSG, body: "hi" }], remaining: 0 },
    inbox_ack: { acknowledged: [MSG], not_acknowledged: [] },
  };
  return {
    name: "orrery-peers",
    serverInfo: { name: "orrery-peers", version: "1" },
    tools: Object.keys(answers).map((name) => ({ name, description: name, inputSchema: { type: "object" } })),
    async call(tool, args) {
      calls.push({ tool, args });
      return { content: [{ type: "text", text: JSON.stringify(answers[tool]) }] };
    },
  };
}

async function open(playbook: PlaybookInput, local: LocalMcpServer[]) {
  const session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    agent: scriptedAgentSpec({
      playbookJson: playbook,
      promptLog: join(root, "prompts.jsonl"),
      permissions: { default: "allow", rules: [] },
    }),
    cwd: root,
    relayMcpServers: true,
    localMcpServers: local,
  });
  sessions.push(session);
  return session;
}

const logged = async () =>
  (await readFile(join(root, "prompts.jsonl"), "utf8"))
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as { mcpCall?: Record<string, unknown> })
    .flatMap((entry) => (entry.mcpCall ? [entry.mcpCall] : []));

const peerTurn = [
  { tool: "peers_list" },
  { tool: "peer_send", arguments: { to: ["{peer:bob}"], body: "hello {peer:bob}" } },
  { tool: "inbox_read" },
  { tool: "inbox_ack", arguments: { message_ids: "{received}" } },
];

describe("scripted agent: MCP over ACP", () => {
  it("calls the declared server's tools in order, filling placeholders from earlier answers", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open({ mcpOverAcp: true, turnCalls: [peerTurn] }, [peersStub(calls)]);
    await session.prompt("work");
    expect(calls).toEqual([
      { tool: "peers_list", args: {} },
      { tool: "peer_send", args: { to: [BOB], body: `hello ${BOB}` } },
      { tool: "inbox_read", args: {} },
      { tool: "inbox_ack", args: { message_ids: [MSG] } },
    ]);
    const log = await logged();
    expect(log.map((c) => c["tool"])).toEqual(["peers_list", "peer_send", "inbox_read", "inbox_ack"]);
    expect(log[1]).toMatchObject({ server: "orrery-peers", json: { message_id: MSG, accepted: true } });
  });

  it("makes the next list's calls on the next turn, and none after the last", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open({ mcpOverAcp: true, turnCalls: [[{ tool: "peers_list" }], [{ tool: "inbox_read" }]] }, [
      peersStub(calls),
    ]);
    await session.prompt("one");
    await session.prompt("two");
    await session.prompt("three");
    expect(calls.map((c) => c.tool)).toEqual(["peers_list", "inbox_read"]);
  });

  it("without MCP over ACP it is given no server, and logs each call as not declared", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open({ turnCalls: [[{ tool: "peers_list" }]] }, [peersStub(calls)]);
    await session.prompt("work");
    expect(calls).toEqual([]);
    expect(await logged()).toEqual([
      { server: "orrery-peers", tool: "peers_list", arguments: {}, error: "not-declared" },
    ]);
  });

  it("stops the turn's calls at a failed call that says stopOnError", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open(
      {
        mcpOverAcp: true,
        turnCalls: [[{ tool: "no_such_tool", stopOnError: true }, { tool: "peers_list" }]],
      },
      [peersStub(calls)],
    );
    await session.prompt("work");
    expect(calls).toEqual([]);
    const log = await logged();
    expect(log).toHaveLength(1);
    expect(log[0]).toHaveProperty("error");
  });
});
