/**
 * Orrery's project memory tools on the two routes that answer them in process (#1815): the Claude
 * Agent SDK's `orrery` server and Codex app-server's `orrery` dynamic tools. The same cases run on
 * both, each through the route's own policy path (the Claude one through its permission bridge): the
 * opt-in stands in for the policy's default only, every call is recorded as `orrery-memory: <tool>`, a
 * refusal never reads like an empty search, and a call is bounded as on the relay.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { silentLogger, type PermissionPolicy } from "@orrery/core";
import {
  answerCodexOrreryTool,
  claudeSdkOrreryServer,
  claudeSdkPermissionBridge,
  CODEX_ORRERY_NAMESPACE,
  CODEX_ORRERY_TOOL_REFUSALS,
  codexOrreryToolSpecs,
  inProcessMemoryServer,
  LocalHost,
  MEMORY_TOOL_POLICY_REFUSALS,
  type CodexOrreryToolsOptions,
  type LocalMcpServer,
} from "../src/index.js";

const TITLE = "orrery-memory: memory_search";
const NOTHING = "no notes match";
const rule = (decision: "allow" | "ask" | "deny"): PermissionPolicy => ({
  default: "allow",
  rules: [{ match: { kind: "other", titlePattern: `^${TITLE}$` }, decision }],
});

const memory = (over: Partial<LocalMcpServer> = {}) => {
  const call = vi.fn<LocalMcpServer["call"]>(async () => ({ content: [{ type: "text", text: NOTHING }] }));
  const server: LocalMcpServer = {
    name: "orrery-memory",
    serverInfo: { name: "orrery-memory", version: "1" },
    tools: ["memory_search", "memory_mark"].map((name) => ({
      name,
      description: name,
      inputSchema: { type: "object" },
    })),
    call,
    ...over,
  };
  return { server, call };
};

interface Setup {
  server: LocalMcpServer;
  policy: () => PermissionPolicy;
  answer?: string;
}
interface Route {
  call: (args?: unknown) => Promise<{ text: string; isError: boolean }>;
  end: () => void;
  decisions: { title: string; decision: string }[];
  asked: unknown[];
}

const clients: Client[] = [];
afterEach(async () => {
  for (const c of clients.splice(0)) await c.close().catch(() => undefined);
});

async function claudeRoute(o: Setup): Promise<Route> {
  const turn = new AbortController();
  const liveTurn = () => (turn.signal.aborted ? undefined : { id: "turn-1", signal: turn.signal });
  const decisions: Route["decisions"] = [];
  const asked: unknown[] = [];
  const bridge = claudeSdkPermissionBridge({
    agent: { id: "claude" },
    sessionId: "sess",
    cwd: "/w",
    loadPolicy: async () => o.policy(),
    liveTurn,
    onPermission: (info) => decisions.push({ title: info.title, decision: info.decision }),
    ...(o.answer
      ? {
          askPermission: async (request) => {
            asked.push(request.toolCall.rawInput);
            return o.answer;
          },
        }
      : {}),
    logger: silentLogger,
    parentOf: () => undefined,
  });
  const sdk = claudeSdkOrreryServer({
    memory: { server: o.server, liveTurn, authorize: bridge.authorizeMemoryTool, logger: silentLogger },
  });
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair();
  await sdk.instance.connect(serverSide);
  const client = new Client({ name: "claude-stand-in", version: "0" });
  await client.connect(clientSide);
  clients.push(client);
  return {
    decisions,
    asked,
    end: () => turn.abort(),
    call: async (args = { query: "x" }) => {
      const r = (await client.callTool({ name: "memory_search", arguments: args as Record<string, unknown> })) as {
        content: { text: string }[];
        isError?: boolean;
      };
      return { text: r.content[0]!.text, isError: r.isError === true };
    },
  };
}

const codexOptions = (o: Partial<CodexOrreryToolsOptions>): CodexOrreryToolsOptions => ({
  sessionId: "sess",
  threadId: () => "thr",
  liveTurn: async () => undefined,
  roots: ["/w"],
  host: new LocalHost({ id: "local", type: "local" }),
  policy: async () => rule("allow"),
  scope: { workspaceCwd: "/w" },
  emit: () => undefined,
  logger: silentLogger,
  ...o,
});
const codexCall = async (o: CodexOrreryToolsOptions, args: unknown = { query: "x" }, threadId = "thr") => {
  const r = await answerCodexOrreryTool(o, {
    threadId,
    turnId: "turn-1",
    callId: "call_1",
    namespace: CODEX_ORRERY_NAMESPACE,
    tool: "memory_search",
    arguments: args,
  });
  return { text: r.contentItems.map((c) => ("text" in c ? c.text : "")).join(""), isError: !r.success };
};

async function codexRoute(o: Setup): Promise<Route> {
  const turn = new AbortController();
  const decisions: Route["decisions"] = [];
  const asked: unknown[] = [];
  const options = codexOptions({
    liveTurn: async (id) =>
      turn.signal.aborted ? undefined : { id, signal: turn.signal, live: () => !turn.signal.aborted, deliverables: [] },
    policy: async () => o.policy(),
    memory: o.server,
    onPermission: (info) => decisions.push({ title: info.title, decision: info.decision }),
    ...(o.answer
      ? {
          askPermission: async (request) => {
            asked.push(request.toolCall.rawInput);
            return o.answer;
          },
        }
      : {}),
  });
  return { decisions, asked, end: () => turn.abort(), call: (args) => codexCall(options, args) };
}

describe.each([
  ["Claude Agent SDK", claudeRoute],
  ["Codex app-server", codexRoute],
] as const)("project memory tools on the %s route", (_name, route) => {
  it("runs under a default that asks or denies, asking nobody, and is recorded on the step", async () => {
    for (const fallback of ["ask", "deny"] as const) {
      const { server, call } = memory();
      const r = await route({ server, policy: () => ({ default: fallback, rules: [] }), answer: "allow" });
      expect(await r.call({ query: "codename", limit: 2 })).toEqual({ text: NOTHING, isError: false });
      expect(call.mock.calls[0]!.slice(0, 2)).toEqual(["memory_search", { query: "codename", limit: 2 }]);
      expect(call.mock.calls[0]![3]).toMatchObject({ turnId: "turn-1" });
      expect(r.asked).toEqual([]);
      expect(r.decisions).toEqual([{ title: TITLE, decision: "orrery" }]);
    }
  });

  it("refuses by a rule that denies, in words no empty search uses, and reads the rule at every call", async () => {
    const { server, call } = memory();
    let policy = rule("allow");
    const r = await route({ server, policy: () => policy });
    expect((await r.call()).isError).toBe(false);
    policy = rule("deny");
    expect(await r.call()).toEqual({ text: MEMORY_TOOL_POLICY_REFUSALS.denied, isError: true });
    expect(call).toHaveBeenCalledTimes(1);
    expect(r.decisions.at(-1)).toEqual({ title: TITLE, decision: "orrery:denied" });
  });

  it("puts a call to a person by a rule that asks, showing what is asked", async () => {
    const yes = memory();
    const allowed = await route({ server: yes.server, policy: () => rule("ask"), answer: "allow" });
    expect(await allowed.call({ query: "codename" })).toEqual({ text: NOTHING, isError: false });
    expect(allowed.asked).toEqual([{ query: "codename" }]);
    const no = memory();
    const declined = await route({ server: no.server, policy: () => rule("ask"), answer: "reject" });
    expect(await declined.call()).toEqual({ text: MEMORY_TOOL_POLICY_REFUSALS.declined, isError: true });
    const nobody = await route({ server: no.server, policy: () => rule("ask") });
    expect(await nobody.call()).toEqual({ text: MEMORY_TOOL_POLICY_REFUSALS["no-answerer"], isError: true });
    expect(no.call).not.toHaveBeenCalled();
  });

  it("refuses outside a live turn, and ends a call with its turn", async () => {
    const call = vi.fn(() => new Promise<never>(() => undefined));
    const { server } = memory({ call });
    const r = await route({ server, policy: () => rule("allow") });
    const pending = r.call();
    await vi.waitFor(() => expect(call).toHaveBeenCalled());
    r.end();
    expect(await pending).toEqual({ text: "memory_search did not answer: the request was cancelled", isError: true });
    expect(await r.call()).toEqual({ text: MEMORY_TOOL_POLICY_REFUSALS["no-turn"], isError: true });
    expect(call).toHaveBeenCalledTimes(1);
    expect(r.decisions.at(-1)).toEqual({ title: TITLE, decision: "orrery:no-turn" });
  });

  it("answers a tool error for a search that fails or runs past the server's deadline", async () => {
    const failing = memory({ call: () => Promise.reject(new Error("/home/me/.orrery/memory is broken")) });
    const broken = await route({ server: failing.server, policy: () => rule("allow") });
    expect(await broken.call()).toEqual({ text: "memory_search did not answer: the request failed", isError: true });
    const slow = memory({ timeoutMs: 20, call: () => new Promise(() => undefined) });
    const late = await route({ server: slow.server, policy: () => rule("allow") });
    expect(await late.call()).toEqual({
      text: "memory_search did not answer: the request's deadline passed",
      isError: true,
    });
  });

  it("waits past the deadline for a write already landing, and tells what it did", async () => {
    const writing = memory({
      timeoutMs: 20,
      call: async (_tool, _args, _signal, context) => {
        context!.committing!();
        await new Promise((r) => setTimeout(r, 80));
        return { content: [{ type: "text", text: "marked" }] };
      },
    });
    const r = await route({ server: writing.server, policy: () => rule("allow") });
    expect(await r.call()).toEqual({ text: "marked", isError: false });
  });
});

describe("route specifics", () => {
  it("lists the tools to Claude so they are never deferred behind its ToolSearch", async () => {
    await claudeRoute({ server: memory().server, policy: () => rule("allow") });
    const { tools } = await clients[0]!.listTools();
    expect(tools.map((t) => [t.name, t._meta?.["anthropic/alwaysLoad"]])).toEqual([
      ["memory_search", true],
      ["memory_mark", true],
    ]);
  });

  it("declares them to Codex, and refuses a subagent thread's call and one this session is not offered", async () => {
    const { server, call } = memory();
    const [ns] = codexOrreryToolSpecs({ read: false, memory: server });
    expect((ns as { tools: { name: string }[] }).tools.map((t) => t.name)).toEqual([
      "update_plan",
      "report_deliverable",
      "memory_search",
      "memory_mark",
    ]);
    expect(await codexCall(codexOptions({ memory: server }), {}, "subagent")).toEqual({
      text: CODEX_ORRERY_TOOL_REFUSALS.otherThread,
      isError: true,
    });
    expect(await codexCall(codexOptions({}))).toEqual({ text: CODEX_ORRERY_TOOL_REFUSALS.memoryOff, isError: true });
    expect(call).not.toHaveBeenCalled();
  });

  it("takes only Orrery's memory tools, and none beside a configured server of the same name", () => {
    const { server } = memory();
    const extra = { ...server, tools: [...server.tools, { name: "other", description: "", inputSchema: {} }] };
    expect(inProcessMemoryServer([extra], [])!.tools.map((t) => t.name)).toEqual(["memory_search", "memory_mark"]);
    expect(inProcessMemoryServer([extra], [{ name: "orrery-memory" }])).toBeUndefined();
    expect(inProcessMemoryServer([{ ...server, name: "elsewhere" }], undefined)).toBeUndefined();
    expect(inProcessMemoryServer(undefined, undefined)).toBeUndefined();
  });
});
