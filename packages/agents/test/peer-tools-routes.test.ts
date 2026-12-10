/**
 * The peer tools on the two in-process routes (#376): the Claude Agent SDK's `orrery` server
 * (`mcp__orrery__peer_send`, …) and Codex app-server's `orrery` dynamic tools. The same cases run
 * on both, over the same handlers and the in-memory PeerService: the bound sender, no live turn,
 * a bad argument, a stale generation. A Codex subagent thread's call is refused.
 */
import { afterEach, describe, expect, it } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import {
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  silentLogger,
  type PeerCaller,
  type PeerScope,
  type PermissionPolicy,
} from "@orrery/core";
import {
  answerCodexOrreryTool,
  claudeSdkOrreryServer,
  claudeSdkPeerToolName,
  CODEX_ORRERY_NAMESPACE,
  codexOrreryToolSpecs,
  LocalHost,
  decidePeerToolCall,
  PEER_TOOL_POLICY_REFUSALS,
  PEER_TOOL_REFUSALS,
  peerToolHandlers,
  peerToolsMcpServer,
  type CodexOrreryToolsOptions,
  type LocalMcpServer,
} from "../src/index.js";
import { FakePeerService } from "@orrery/testing";
import { ORRERY_TOOL_REFUSALS } from "../src/codex-app-server-orrery-tools.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

async function peers() {
  const service = new FakePeerService();
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const me = await join("me");
  const other = await join("other");
  const server = peerToolsMcpServer({
    handlers: peerToolHandlers(service),
    binding: () => ({ ...me, runId: rootRunId, stepRunId: "s", delegationId: "s" }),
    can: ["discover", "send", "receive"],
  });
  return { service, me, other, server };
}

type Call = (tool: string, args: unknown, live?: boolean) => Promise<{ text: string; isError: boolean }>;

/** The Claude Agent SDK route: an MCP client stands in for Claude. */
const clients: Client[] = [];
afterEach(async () => {
  for (const c of clients.splice(0)) await c.close().catch(() => undefined);
});
const OPEN: PermissionPolicy = { default: "allow", rules: [] };

async function claudeRoute(
  server: LocalMcpServer,
  policy: PermissionPolicy = OPEN,
): Promise<{ call: Call; names: () => Promise<string[]> }> {
  const state = { live: true };
  const turnSignal = new AbortController().signal;
  const sdk = claudeSdkOrreryServer({
    peers: {
      server,
      liveTurn: () => (state.live ? { id: "turn-1", signal: turnSignal } : undefined),
      // As the permission bridge's `authorizePeerTool` decides it, with nobody to ask.
      authorize: async (tool, toolUseId, signal) => {
        const decided = await decidePeerToolCall({
          tool,
          toolCallId: toolUseId,
          sessionId: "sess",
          policy: async () => policy,
          scope: { workspaceCwd: "/w" },
          turn: { id: "turn-1", signal },
          live: () => state.live,
          note: () => undefined,
        });
        return decided.allowed ? undefined : PEER_TOOL_POLICY_REFUSALS[decided.refusal];
      },
    },
  });
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await sdk.instance.connect(serverSide);
  const client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  clients.push(client);
  return {
    call: async (tool, args, live = true) => {
      state.live = live;
      const r = (await client.callTool({ name: tool, arguments: args as Record<string, unknown> })) as {
        content: { text: string }[];
        isError?: boolean;
      };
      return { text: r.content[0]!.text, isError: r.isError === true };
    },
    names: async () => (await client.listTools()).tools.map((t) => t.name),
  };
}

/** The Codex app-server route: `item/tool/call` answered as the session would. */
function codexRoute(
  server: LocalMcpServer,
  policy: PermissionPolicy = OPEN,
  callId = "call_1",
): { call: Call; options: (live: boolean) => CodexOrreryToolsOptions } {
  const controller = new AbortController();
  const options = (live: boolean): CodexOrreryToolsOptions => ({
    sessionId: "sess",
    threadId: () => "thr",
    liveTurn: async (id) =>
      id === "turn-1" && live ? { id, signal: controller.signal, live: () => live, deliverables: [] } : undefined,
    roots: ["/w"],
    host: new LocalHost({ id: "local", type: "local" }),
    policy: async () => policy,
    scope: { workspaceCwd: "/w" },
    emit: () => undefined,
    peers: server,
    logger: silentLogger,
  });
  return {
    options,
    call: async (tool, args, live = true) => {
      const r = await answerCodexOrreryTool(options(live), {
        threadId: "thr",
        turnId: "turn-1",
        callId,
        namespace: CODEX_ORRERY_NAMESPACE,
        tool,
        arguments: args,
      });
      return { text: r.contentItems.map((c) => ("text" in c ? c.text : "")).join(""), isError: !r.success };
    },
  };
}

const routes: [string, (server: LocalMcpServer, policy?: PermissionPolicy) => Promise<{ call: Call }>][] = [
  ["Claude Agent SDK", claudeRoute],
  ["Codex app-server", async (server, policy) => codexRoute(server, policy)],
];

describe.each(routes)("peer tools on the %s route", (_name, route) => {
  it("sends as the bound participant and reads framed messages", async () => {
    const { service, me, other, server } = await peers();
    const { call } = await route(server);
    const sent = await call("peer_send", { to: [other.participantId], body: "hi" });
    expect(sent.isError).toBe(false);
    expect((await service.claim(other, { via: "tools" })).messages.map((m) => m.sender.participantId)).toEqual([
      me.participantId,
    ]);
    await service.send(other, {
      to: [me.participantId],
      body: "answer",
      idempotencyKey: derivedPeerIdempotencyKey(other.participantId, 1, "x"),
    });
    const read = await call("inbox_read", {});
    expect(JSON.parse(read.text)).toMatchObject({ messages: [{ body: "answer", from: { id: other.participantId } }] });
  });

  it("refuses outside a live turn, and a malformed or forged argument", async () => {
    const { other, server } = await peers();
    const { call } = await route(server);
    expect(await call("peers_list", {}, false)).toEqual({ text: PEER_TOOL_REFUSALS.noTurn, isError: true });
    expect(await call("peer_send", { to: [other.participantId], body: "x", from: other.participantId })).toEqual({
      text: PEER_TOOL_REFUSALS.badInput,
      isError: true,
    });
  });

  it("is decided by Orrery's policy as orrery-peers: <tool>; the grant stands in for the default only", async () => {
    const { server } = await peers();
    const rule = (decision: "deny" | "ask") => ({
      default: "allow" as const,
      rules: [{ match: { kind: "other" as const, titlePattern: "^orrery-peers: peers_list$" }, decision }],
    });
    // A default that denies or asks does not decide Orrery's own tool.
    for (const fallback of ["deny", "ask"] as const) {
      const { call } = await route(server, { default: fallback, rules: [] });
      expect((await call("peers_list", {})).isError).toBe(false);
    }
    const denied = await route(server, rule("deny"));
    expect(await denied.call("peers_list", {})).toEqual({ text: PEER_TOOL_POLICY_REFUSALS.denied, isError: true });
    // A rule that asks puts it to a person; here nobody can answer.
    const asks = await route(server, rule("ask"));
    expect(await asks.call("peers_list", {})).toEqual({
      text: PEER_TOOL_POLICY_REFUSALS["no-answerer"],
      isError: true,
    });
  });

  it("refuses a session whose participant moved on", async () => {
    const { service, me, server } = await peers();
    await service.advanceGeneration({
      scopeId: me.scopeId,
      participantId: me.participantId,
      attempt: { stepRunId: "s2" },
      deliveryMode: "tools",
    });
    const { call } = await route(server);
    expect(await call("inbox_read", {})).toEqual({ text: PEER_TOOL_REFUSALS.stale, isError: true });
  });
});

describe("route specifics", () => {
  it("derives the send key from Codex's own call id, so a repeated delivery of one call sends once", async () => {
    const { service, other, server } = await peers();
    const again = codexRoute(server, OPEN, "call_same");
    const first = await again.call("peer_send", { to: [other.participantId], body: "once" });
    const second = await again.call("peer_send", { to: [other.participantId], body: "once" });
    expect(JSON.parse(second.text)).toMatchObject({ message_id: JSON.parse(first.text).message_id, replayed: true });
    expect((await service.claim(other, { via: "tools" })).messages).toHaveLength(1);
  });

  it("names the tools mcp__orrery__<tool> on the Claude Agent SDK route", async () => {
    const { server } = await peers();
    const { names } = await claudeRoute(server);
    expect(await names()).toEqual(server.tools.map((t) => t.name));
    expect(claudeSdkPeerToolName("peer_send")).toBe("mcp__orrery__peer_send");
  });

  it("declares the peer tools in Codex's orrery namespace, and refuses a subagent thread's call", async () => {
    const { server } = await peers();
    const [ns] = codexOrreryToolSpecs({ read: false, peers: server });
    expect((ns as { tools: { name: string }[] }).tools.map((t) => t.name)).toEqual([
      "update_plan",
      "report_deliverable",
      ...server.tools.map((t) => t.name),
    ]);
    const { options } = codexRoute(server);
    const r = await answerCodexOrreryTool(options(true), {
      threadId: "subagent-thread",
      turnId: "turn-1",
      namespace: CODEX_ORRERY_NAMESPACE,
      tool: "peers_list",
      arguments: {},
    });
    expect(r).toMatchObject({ success: false, contentItems: [{ text: ORRERY_TOOL_REFUSALS.otherThread }] });
  });
});
