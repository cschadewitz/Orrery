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
import { renderDeliverablesBlock } from "@orrery/core";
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

/**
 * A stand-in `orrery-peers` server: answers each tool with fixed JSON and records the calls.
 * `refuse` answers with a tool error (`isError`); `inbox_wait` blocks until its request ends.
 */
function peersStub(calls: { tool: string; args: unknown }[], seen?: { aborted?: boolean }): LocalMcpServer {
  const answers: Record<string, unknown> = {
    peers_list: { peers: [{ id: BOB, label: "bob", receives: true }] },
    peer_send: { message_id: MSG, accepted: true, replayed: false, recipients: 1, expires_at: "2026-12-10T00:00:00Z" },
    inbox_read: { notice: "n", messages: [{ message_id: MSG, body: "hi" }], remaining: 0 },
    inbox_ack: { acknowledged: [MSG], not_acknowledged: [] },
    refuse: { code: "PEER_DENIED" },
    inbox_wait: { outcome: "timeout" },
  };
  return {
    name: "orrery-peers",
    serverInfo: { name: "orrery-peers", version: "1" },
    tools: Object.keys(answers).map((name) => ({ name, description: name, inputSchema: { type: "object" } })),
    async call(tool, args, signal) {
      calls.push({ tool, args });
      if (tool === "inbox_wait")
        await new Promise<void>((resolve) => {
          if (signal.aborted) return resolve();
          signal.addEventListener("abort", () => resolve(), { once: true });
        });
      if (tool === "inbox_wait" && signal.aborted && seen) seen.aborted = true;
      return {
        content: [{ type: "text", text: JSON.stringify(answers[tool]) }],
        ...(tool === "refuse" ? { isError: true } : {}),
      };
    },
  };
}

async function open(playbook: PlaybookInput, local: LocalMcpServer[], spec: { mcpOverAcp?: boolean } = {}) {
  const session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    agent: scriptedAgentSpec({
      playbookJson: playbook,
      promptLog: join(root, "prompts.jsonl"),
      permissions: { default: "allow", rules: [] },
      ...spec,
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
    const session = await open({ mcpOverAcp: true, mcpTrace: "full", turnCalls: [peerTurn] }, [peersStub(calls)]);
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

  it("asks peers_list again until the peer it waits for has the presence it waits for", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const stub = peersStub(calls);
    const presences = ["disconnected", "busy", "listening"];
    const server: LocalMcpServer = {
      ...stub,
      async call(tool, args, signal) {
        if (tool !== "peers_list") return stub.call(tool, args, signal);
        calls.push({ tool, args });
        const peer = { id: BOB, label: "bob", receives: true, presence: presences.shift() ?? "listening" };
        return { content: [{ type: "text", text: JSON.stringify({ peers: [peer] }) }] };
      },
    };
    const turnCalls = [[{ tool: "peers_list", untilPeer: "bob", untilPresence: "listening" as const }, peerTurn[1]!]];
    const session = await open({ mcpOverAcp: true, turnCalls }, [server]);
    await session.prompt("work");
    expect(calls.map((c) => c.tool)).toEqual(["peers_list", "peers_list", "peers_list", "peer_send"]);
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
      {
        server: "orrery-peers",
        tool: "peers_list",
        argumentNames: [],
        outcome: "error",
        notDeclared: true,
        answerBytes: 0,
      },
    ]);
  });

  it("ends the turn at a failed turn-level call that says stopOnError: no deliverable after it", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open(
      {
        mcpOverAcp: true,
        turnCalls: [[{ tool: "no_such_tool", stopOnError: true }, { tool: "peers_list" }]],
      },
      [peersStub(calls)],
    );
    const out = join(root, "out.md");
    const turn = await session.prompt(renderDeliverablesBlock([{ kind: "note", path: out, required: true }]));
    expect(turn.stopReason).toBe("end_turn");
    expect(calls).toEqual([]);
    const log = await logged();
    expect(log).toHaveLength(1);
    expect(log[0]).toMatchObject({ tool: "no_such_tool", outcome: "error" });
    await expect(readFile(out, "utf8")).rejects.toThrow();
  });

  it("keeps argument values and answers out of the ordinary trace, errors included", async () => {
    const CANARY = "canary-value-not-a-secret-1914";
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open(
      {
        mcpOverAcp: true,
        vars: { TOKENISH: CANARY },
        turnCalls: [
          [
            { tool: "peer_send", arguments: { to: ["x"], body: "{var:TOKENISH}" } },
            { tool: "no_such_tool", arguments: { body: "{var:TOKENISH}" } },
            { server: "undeclared", tool: "t", arguments: { body: "{var:TOKENISH}" } },
          ],
        ],
      },
      [peersStub(calls)],
    );
    await session.prompt("work");
    // The value went to the server: it is the call's argument.
    expect(calls[0]).toEqual({ tool: "peer_send", args: { to: ["x"], body: CANARY } });
    const raw = await readFile(join(root, "prompts.jsonl"), "utf8");
    expect(raw).not.toContain(CANARY);
    expect((await logged()).map((c) => [c["tool"], c["outcome"], c["argumentNames"]])).toEqual([
      ["peer_send", "ok", ["body", "to"]],
      ["no_such_tool", "error", ["body"]],
      ["t", "error", ["body"]],
    ]);
  });

  it("advertises MCP over ACP when the spec says so, whatever the playbook says", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open({ turnCalls: [[{ tool: "peers_list" }]] }, [peersStub(calls)], { mcpOverAcp: true });
    await session.prompt("work");
    expect(calls.map((c) => c.tool)).toEqual(["peers_list"]);
  });

  it("fills {received} inside a nested array, and logs placeholders that found nothing", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open(
      {
        mcpOverAcp: true,
        turnCalls: [
          [
            { tool: "inbox_read" },
            { tool: "inbox_ack", arguments: { message_ids: ["msg_first", "{received}"] } },
            { tool: "peer_send", arguments: { to: ["{peer:carol}"], body: "{var:MISSING}" } },
          ],
        ],
      },
      [peersStub(calls)],
    );
    await session.prompt("work");
    expect(calls[1]).toEqual({ tool: "inbox_ack", args: { message_ids: ["msg_first", MSG] } });
    expect(calls[2]).toEqual({ tool: "peer_send", args: { to: ["unknown-peer:carol"], body: "unknown-var:MISSING" } });
    const log = await logged();
    expect(log[1]?.["unresolved"]).toBeUndefined();
    expect(log[2]).toMatchObject({ tool: "peer_send", unresolved: ["peer:carol", "var:MISSING"] });
  });

  it("makes a deliverable's own calls before writing it, and skips the write after a stopOnError tool error", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const session = await open(
      {
        mcpOverAcp: true,
        kinds: {
          kept: [{ mcpCalls: [{ tool: "peers_list" }] }],
          refused: [{ mcpCalls: [{ tool: "refuse", stopOnError: true }, { tool: "peers_list" }] }],
        },
      },
      [peersStub(calls)],
    );
    const kept = join(root, "kept.md");
    const refused = join(root, "refused.md");
    const turn = await session.prompt(
      renderDeliverablesBlock([
        { kind: "kept", path: kept, required: true },
        { kind: "refused", path: refused, required: true },
      ]),
    );
    expect(turn.stopReason).toBe("end_turn");
    expect(calls.map((c) => c.tool)).toEqual(["peers_list", "refuse"]);
    expect(await readFile(kept, "utf8")).toContain("kept");
    await expect(readFile(refused, "utf8")).rejects.toThrow();
    expect((await logged()).map((c) => [c["tool"], c["outcome"]])).toEqual([
      ["peers_list", "ok"],
      ["refuse", "is-error"],
    ]);
  });

  it("a cancel aborts the tool call in flight and ends the turn as cancelled", async () => {
    const calls: { tool: string; args: unknown }[] = [];
    const seen: { aborted?: boolean } = {};
    const session = await open({ mcpOverAcp: true, turnCalls: [[{ tool: "inbox_wait" }, { tool: "peers_list" }]] }, [
      peersStub(calls, seen),
    ]);
    const controller = new AbortController();
    const turn = session.prompt("work", { signal: controller.signal });
    await expect.poll(() => calls.length).toBe(1);
    controller.abort("stop");
    expect((await turn).stopReason).toBe("cancelled");
    await expect.poll(() => seen.aborted).toBe(true);
    expect(calls.map((c) => c.tool)).toEqual(["inbox_wait"]);
  });

  it("fills {var:NAME} only from the playbook's vars, never the process environment", async () => {
    process.env["ORRERY_TEST_NOT_A_VAR_1914"] = "from-the-environment";
    try {
      const calls: { tool: string; args: unknown }[] = [];
      const session = await open(
        {
          mcpOverAcp: true,
          turnCalls: [[{ tool: "peer_send", arguments: { body: "{var:ORRERY_TEST_NOT_A_VAR_1914} {env:HOME}" } }]],
        },
        [peersStub(calls)],
      );
      await session.prompt("work");
      expect(calls[0]?.args).toEqual({ body: "unknown-var:ORRERY_TEST_NOT_A_VAR_1914 {env:HOME}" });
    } finally {
      delete process.env["ORRERY_TEST_NOT_A_VAR_1914"];
    }
  });
});
