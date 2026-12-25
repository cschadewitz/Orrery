/**
 * Orrery's own tools as local MCP servers (#1398): answered in Orrery's process through the same
 * relay a hooked session's configured servers use (#704). Here a real ACP agent over stdio is
 * given one. A call needs the live turn and is recorded; Orrery's tool policy for agent tools does
 * not decide it. A tool that fails or runs out of time answers a tool error and the turn goes on.
 * An agent that cannot take relayed servers just goes without them.
 */
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { AgentSpecSchema, type Logger } from "@orrery/core";
import {
  LocalHost,
  openAcpSession,
  type AgentSession,
  type LocalMcpServer,
  type OpenSessionOptions,
} from "@orrery/agents";

/**
 * An ACP agent that offers MCP over ACP (unless `NO_ACP`) and writes the `session/new` params to
 * `SEEN_LOG`. At `session/new` it discovers and lists every server (`LIST_LOG`), and with
 * `OUTSIDE_CALL` also calls `memory_search` outside any turn. Each prompt's text is a JSON list of
 * requests it sends every server in the turn; the outcomes go to `RESULT_LOG`.
 */
const agentScript = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const fs = require("node:fs");
// Renamed into place, so a test that finds a log finds it complete.
const writeLog = (file, value) => {
  fs.writeFileSync(file + ".tmp", JSON.stringify(value));
  fs.renameSync(file + ".tmp", file);
};
const send = (o) => process.stdout.write(JSON.stringify(o) + "\\n");
let nextId = 1000;
let n = 0;
let servers = [];
const waiting = new Map();
const request = (method, params) => new Promise((resolve) => {
  const id = ++nextId;
  waiting.set(id, resolve);
  send({ jsonrpc: "2.0", id, method, params });
});
const meta = { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": { name: "agent", version: "0" }, "io.modelcontextprotocol/clientCapabilities": {} };
const mcp = (serverId, method, params) => request("mcp/message", { serverId, requestId: "r" + ++n, method, params: { ...(params || {}), _meta: meta } });
rl.on("line", async (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize")
    send({ jsonrpc: "2.0", id: m.id, result: { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: false, mcpCapabilities: { acp: process.env.NO_ACP ? false : true } }, agentInfo: { name: "local-agent", version: "0" } } });
  else if (m.method === "session/new") {
    writeLog(process.env.SEEN_LOG, m.params);
    servers = m.params.mcpServers;
    send({ jsonrpc: "2.0", id: m.id, result: { sessionId: "s1" } });
    const out = [];
    for (const s of servers) {
      out.push(await mcp(s.serverId, "server/discover"));
      out.push(await mcp(s.serverId, "tools/list"));
      if (process.env.OUTSIDE_CALL) out.push(await mcp(s.serverId, "tools/call", { name: "memory_search", arguments: { query: "x" } }));
    }
    writeLog(process.env.LIST_LOG, out);
  } else if (m.method === "session/prompt") {
    const ops = JSON.parse(m.params.prompt[0].text);
    const out = [];
    for (const s of servers) for (const [method, params] of ops) out.push(await mcp(s.serverId, method, params));
    writeLog(process.env.RESULT_LOG, out);
    send({ jsonrpc: "2.0", id: m.id, result: { stopReason: "end_turn" } });
  } else if (m.id !== undefined && waiting.has(m.id)) {
    const resolve = waiting.get(m.id);
    waiting.delete(m.id);
    const r = m.error ? { error: m.error } : m.result;
    resolve(r && r.error ? { acpError: r.error } : r && "result" in r ? r.result : r);
  }
});
setInterval(() => {}, 1000);
`;

const dirs: string[] = [];
const sessions: AgentSession[] = [];
afterEach(async () => {
  for (const s of sessions.splice(0)) await s.close().catch(() => undefined);
  for (const d of dirs.splice(0)) await rm(d, { recursive: true, force: true });
});

const logger: Logger = {
  debug: () => undefined,
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined,
  log: () => undefined,
  child: () => logger,
};

/** A stand-in for Orrery's memory server: `memory_search` echoes, `slow` never answers, `boom` throws. */
function localServer(calls: unknown[] = []): LocalMcpServer {
  return {
    name: "orrery-memory",
    serverInfo: { name: "orrery-memory", version: "1" },
    instructions: "Orrery's project memory.",
    timeoutMs: 400,
    tools: [
      { name: "memory_search", description: "Search.", inputSchema: { type: "object" } },
      { name: "slow", description: "Never answers.", inputSchema: { type: "object" } },
      { name: "boom", description: "Fails.", inputSchema: { type: "object" } },
    ],
    async call(tool, args, signal) {
      calls.push({ tool, args });
      if (tool === "slow")
        return new Promise((_, reject) => signal.addEventListener("abort", () => reject(new Error("aborted"))));
      if (tool === "boom") throw new Error("the store is on fire");
      return { content: [{ type: "text", text: `found ${JSON.stringify(args)}` }] };
    },
  };
}

async function setup(
  opts: {
    noAcp?: boolean;
    outsideCall?: boolean;
    relay?: OpenSessionOptions["relayMcpServers"];
    local?: LocalMcpServer[];
    permissions?: { default: "allow" | "ask" | "deny"; rules: unknown[] };
    onPermission?: OpenSessionOptions["onPermission"];
    askPermission?: OpenSessionOptions["askPermission"];
  } = {},
) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-1398-local-"));
  dirs.push(dir);
  const agentFile = join(dir, "agent.cjs");
  await writeFile(agentFile, agentScript);
  const seenLog = join(dir, "seen.json");
  const resultLog = join(dir, "results.json");
  const listLog = join(dir, "list.json");
  const session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    agent: AgentSpecSchema.parse({
      id: "local",
      command: process.execPath,
      args: [agentFile],
      env: {
        SEEN_LOG: seenLog,
        RESULT_LOG: resultLog,
        LIST_LOG: listLog,
        ...(opts.outsideCall ? { OUTSIDE_CALL: "1" } : {}),
        ...(opts.noAcp ? { NO_ACP: "1" } : {}),
      },
      permissions: opts.permissions ?? { default: "allow", rules: [] },
    }),
    cwd: dir,
    logger,
    handshakeTimeoutMs: 10_000,
    relayMcpServers: opts.relay ?? true,
    localMcpServers: opts.local ?? [localServer()],
    ...(opts.onPermission ? { onPermission: opts.onPermission } : {}),
    ...(opts.askPermission ? { askPermission: opts.askPermission } : {}),
  });
  sessions.push(session);
  const read = async <T>(file: string): Promise<T> => {
    for (let i = 0; i < 100; i++) {
      const text = await readFile(file, "utf8").catch(() => undefined);
      if (text !== undefined) return JSON.parse(text) as T;
      await new Promise((r) => setTimeout(r, 50));
    }
    throw new Error(`nothing was written to ${file}`);
  };
  return {
    session,
    seen: () => read<{ mcpServers: Record<string, unknown>[] }>(seenLog),
    listed: () => read<Record<string, unknown>[]>(listLog),
    turn: async (ops: unknown[]) => {
      await session.prompt([{ type: "text", text: JSON.stringify(ops) }]);
      return read<Record<string, unknown>[]>(resultLog);
    },
  };
}

const call = (name: string, args: unknown = { query: "lint" }) => ["tools/call", { name, arguments: args }];

describe("Orrery's own tools as local MCP servers (#1398)", () => {
  it("are declared by name only, described, and answered in the turn even where the policy denies agent tools", async () => {
    const calls: unknown[] = [];
    const recorded: { title: string; decision: string }[] = [];
    const t = await setup({
      local: [localServer(calls)],
      // Orrery's own tool is not one of the agent's: the agent-tool policy does not decide it.
      permissions: { default: "deny", rules: [] },
      onPermission: (info) => recorded.push({ title: info.title, decision: info.decision }),
    });
    expect((await t.seen()).mcpServers).toEqual([{ type: "acp", name: "orrery-memory", serverId: expect.any(String) }]);
    const [discover, list] = await t.listed();
    expect(discover).toEqual({
      supportedVersions: ["2026-07-28"],
      capabilities: { tools: {} },
      serverInfo: { name: "orrery-memory", version: "1" },
      instructions: "Orrery's project memory.",
    });
    expect((list as { tools: { name: string }[] }).tools.map((tool) => tool.name)).toEqual([
      "memory_search",
      "slow",
      "boom",
    ]);
    const [answer] = await t.turn([call("memory_search")]);
    expect(answer).toEqual({ content: [{ type: "text", text: 'found {"query":"lint"}' }] });
    expect(calls).toEqual([{ tool: "memory_search", args: { query: "lint" } }]);
    expect(recorded).toEqual([{ title: "orrery-memory: memory_search", decision: "mcp:orrery" }]);
  });

  it("lets an explicit deny rule refuse memory_search, now and at the handoff", async () => {
    const calls: unknown[] = [];
    const recorded: string[] = [];
    const t = await setup({
      local: [localServer(calls)],
      permissions: {
        default: "allow",
        rules: [{ match: { kind: "other", titlePattern: "^orrery-memory: memory_search$" }, decision: "deny" }],
      },
      onPermission: (info) => recorded.push(info.decision),
    });
    const [answer] = await t.turn([call("memory_search")]);
    expect(answer).toEqual({ acpError: expect.objectContaining({ message: expect.stringMatching(/denies it/) }) });
    expect(calls).toEqual([]);
    expect(recorded).toEqual(["mcp:orrery:denied"]);
  });

  it.each([
    ["allows it once a person does", "allow_once", true],
    ["refuses it when the person refuses", "reject_once", false],
  ] as const)("puts memory_search to a person when a rule asks about it, and %s", async (_what, answer, answered) => {
    const calls: unknown[] = [];
    const recorded: string[] = [];
    const asked: string[] = [];
    const t = await setup({
      local: [localServer(calls)],
      // The default would let the opt-in decide; the matching rule asks instead.
      permissions: {
        default: "deny",
        rules: [{ match: { kind: "other", titlePattern: "^orrery-memory: memory_search$" }, decision: "ask" }],
      },
      onPermission: (info) => recorded.push(info.decision),
      askPermission: async (req) => {
        asked.push(req.toolCall.title ?? "");
        return req.options.find((o) => o.kind === answer)?.optionId;
      },
    });
    const [result] = await t.turn([call("memory_search")]);
    expect(asked).toEqual(["orrery-memory: memory_search"]);
    if (answered) {
      expect(result).toEqual({ content: [{ type: "text", text: 'found {"query":"lint"}' }] });
      expect(calls).toHaveLength(1);
      expect(recorded).toEqual(["mcp:ask:allow_once"]);
    } else {
      expect(result).toEqual({ acpError: expect.anything() });
      expect(calls).toEqual([]);
      expect(recorded).not.toContain("mcp:orrery");
    }
  });

  it("gives no other local tool, on any server, the exception: the policy decides it", async () => {
    const calls: unknown[] = [];
    const recorded: { title: string; decision: string }[] = [];
    const other: LocalMcpServer = { ...localServer(calls), name: "orrery-other" };
    const t = await setup({
      // Default deny: memory_search on orrery-memory is allowed; nothing else is.
      local: [localServer(calls), other],
      permissions: { default: "deny", rules: [] },
      onPermission: (info) => recorded.push({ title: info.title, decision: info.decision }),
    });
    const [search, boom, otherSearch, otherBoom] = await t.turn([call("memory_search"), call("boom")]);
    expect(search).toEqual({ content: [{ type: "text", text: 'found {"query":"lint"}' }] });
    for (const refused of [boom, otherSearch, otherBoom])
      expect(refused).toEqual({
        acpError: expect.objectContaining({ message: expect.stringMatching(/policy says deny/) }),
      });
    expect(calls).toEqual([{ tool: "memory_search", args: { query: "lint" } }]);
    expect(recorded).toEqual([
      { title: "orrery-memory: memory_search", decision: "mcp:orrery" },
      { title: "orrery-memory: boom", decision: "mcp:deny" },
      { title: "orrery-other: memory_search", decision: "mcp:deny" },
      { title: "orrery-other: boom", decision: "mcp:deny" },
    ]);
  });

  it("gives the exception to memory_mark too, and tells the tool its turn (#1401)", async () => {
    const seen: unknown[] = [];
    const recorded: string[] = [];
    const server: LocalMcpServer = {
      ...localServer(),
      tools: [{ name: "memory_mark", description: "Mark.", inputSchema: { type: "object" } }],
      async call(tool, _args, _signal, context) {
        seen.push({ tool, turnId: context?.turnId });
        return { content: [{ type: "text", text: "marked" }] };
      },
    };
    const t = await setup({
      local: [server],
      permissions: { default: "deny", rules: [] },
      onPermission: (info) => recorded.push(info.decision),
    });
    const [answer] = await t.turn([call("memory_mark", { label: "x" })]);
    expect(answer).toEqual({ content: [{ type: "text", text: "marked" }] });
    expect(seen).toEqual([{ tool: "memory_mark", turnId: expect.any(String) }]);
    expect(recorded).toEqual(["mcp:orrery"]);
  });

  it("reports a write that landed after the deadline as done, and writes nothing once the call ended (#1401)", async () => {
    const written: string[] = [];
    const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
    const writer: LocalMcpServer = {
      ...localServer(),
      timeoutMs: 150,
      tools: [
        { name: "memory_mark", description: "Committed at once, lands late.", inputSchema: { type: "object" } },
        { name: "memory_propose", description: "Waits in line past its deadline.", inputSchema: { type: "object" } },
      ],
      async call(tool, _args, _signal, context) {
        if (tool === "memory_mark") {
          context?.committing?.();
          await wait(400);
          written.push("mark");
          return { content: [{ type: "text", text: "marked" }] };
        }
        await wait(400);
        context?.committing?.(); // the call has ended: this throws and nothing is written
        written.push("proposal");
        return { content: [{ type: "text", text: "proposed" }] };
      },
    };
    const t = await setup({ local: [writer] });
    const [mark, proposal] = await t.turn([call("memory_mark", { label: "x" }), call("memory_propose", {})]);
    expect(mark).toEqual({ content: [{ type: "text", text: "marked" }] });
    expect(proposal).toEqual({
      content: [{ type: "text", text: "memory_propose did not answer: the request's deadline passed" }],
      isError: true,
    });
    await wait(500);
    expect(written).toEqual(["mark"]);
  });

  it("refuses a call outside the turn, and records it", async () => {
    const calls: unknown[] = [];
    const recorded: string[] = [];
    const t = await setup({
      local: [localServer(calls)],
      outsideCall: true,
      onPermission: (info) => recorded.push(info.decision),
    });
    const [, , outside] = await t.listed();
    expect(outside).toEqual({ acpError: expect.objectContaining({ message: expect.stringMatching(/no live turn/) }) });
    expect(calls).toEqual([]);
    expect(recorded).toEqual(["mcp:orrery:no-turn"]);
  });

  it("answers a tool error for a tool that fails or runs out of time, and the turn goes on", async () => {
    const t = await setup();
    const [slow, boom, after, unknown] = await t.turn([
      call("slow"),
      call("boom"),
      call("memory_search"),
      call("nope"),
    ]);
    expect(slow).toEqual({
      content: [{ type: "text", text: "slow did not answer: the request's deadline passed" }],
      isError: true,
    });
    expect(boom).toEqual({
      content: [{ type: "text", text: "boom did not answer: the request failed" }],
      isError: true,
    });
    // What the failing tool said stays in Orrery's log.
    expect(JSON.stringify(boom)).not.toContain("fire");
    expect(after).toEqual({ content: [{ type: "text", text: 'found {"query":"lint"}' }] });
    expect(unknown).toEqual({
      acpError: expect.objectContaining({ message: expect.stringMatching(/no tool "nope"/) }),
    });
  });

  it("are left out for an agent without MCP over ACP, or one Orrery does not relay for, and the session opens", async () => {
    expect((await (await setup({ noAcp: true })).seen()).mcpServers).toEqual([]);
    expect((await (await setup({ relay: () => false })).seen()).mcpServers).toEqual([]);
    expect((await (await setup({ relay: false })).seen()).mcpServers).toEqual([]);
  });
});
